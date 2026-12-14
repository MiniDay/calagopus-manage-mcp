---
name: calagopus-panel
description: Use when the user wants to operate a Calagopus game server panel — start, stop or restart a server, send it a console command, check whether it is up, read its logs, browse its files, or move files between this machine and the server — through the mcp__calagopus__* tools. Also use when one of those tools fails and the failure needs interpreting for the user.
---

[简体中文](SKILL.zh.md)

# Operating a Calagopus server

Ten `mcp__calagopus__*` tools drive one Calagopus panel over its client API. They own
power state, the console, logs and files for **one panel**; they do not cover panel
administration (users, nodes, eggs, backups). For those, point the user at the panel UI.

## Where to start

- **Something failed with an auth or permission error, or you do not know what this key can
  reach** → `mcp__calagopus__calagopus_panel_info`. It verifies the URL and key and reports
  the account, the server count, the allowed local directories, and the working directory.
- **You need to name a server** → `mcp__calagopus__calagopus_list_servers`. Every other tool
  takes `server`.
- **Otherwise** → go straight to the tool the request needs.

## Naming the server

`server` accepts the full UUID, the eight-character short id, or the **exact server name**
(case-insensitive). Names are what users say, so pass the name; a short id is the compact
one to show back in your reply. An ambiguous name fails with the candidates listed — pick
one from that error rather than guessing. `CALAGOPUS_DEFAULT_SERVER` may already be set, in
which case `server` can be omitted.

The default list covers owned and shared servers. When the task requires admin access to other servers, call `calagopus_list_servers` separately with `other: true`. Use the returned full UUID for subsequent calls because name lookup searches only the default list.

## Recipes

### Is it up? What is happening?

`mcp__calagopus__calagopus_server_status`. Read `state` and the limits block. This is much
cheaper than reading logs, so reach for it first and for follow-ups. Done when you can state
the power state and whether anything is suspended, installing or transferring.

### Restart / stop / start it

`mcp__calagopus__calagopus_server_power` with `action`. The call waits (default 3 minutes, and
never longer than 5) and reports what it observed, so a returned `settled: true` with
`state_after: running` means the server is genuinely back — you do not need to poll. On
`settled: false`, say the transition was still in progress and offer to check again; the
request was accepted.

A restart is only reported as settled once the server has shown that it cycled: the reported
state moved away from where it started, or its uptime reset. When the note says the panel
reported neither, the panel itself has stopped updating its state — report that rather than
assuming the restart worked.

`stop` and `restart` are accepted only while the server is `running`; in any other state the
tool refuses on purpose, because a stop sent during startup can leave certain software stuck
in `stopping` forever. A server wedged in `starting` or `stopping` is brought down with
`kill`.

### Why did it crash / what did it print?

`mcp__calagopus__calagopus_server_logs` with `lines`. Read from the **end**: the mistake is
usually in the last few lines (a stack trace, `OutOfMemoryError`, a missing plugin). Quote the
relevant 3–10 lines rather than the whole tail, and raise `max_chars` only if a `truncated`
flag says output was cut. Colour codes are stripped by default; set `strip_ansi: false` only if
the terminal escapes are themselves what you need to see.

### The log is too big to read, or you will search it more than once

Snapshot it instead of pulling it into the conversation.
`mcp__calagopus__calagopus_server_snapshot_logs` with `lines` writes the tail to
`<save_dir>/<server>-<timestamp>.log` (prefer passing an absolute `save_dir`; relative paths,
including the default `logs`, resolve against the process working directory) and returns the
absolute `file_path`. Then search the file with local tools — for
example `rg -n "exception|OutOfMemory" "<file_path>"` — and quote only what you found.
`short_of_request: true` means the console held fewer lines than requested: the capture is
complete, just shorter. Terminal colour codes are stripped by default; pass
`strip_ansi: false` only when the escapes themselves are the evidence.

### Send a command and see the answer

`mcp__calagopus__calagopus_server_command` with `read_back_lines` set (e.g. 20). Setting it is
what makes the reply visible — without it you only know the command was accepted. The server
must have a live container: the panel accepts a console command while the server is `starting`
or `running`, and refuses it only once the server is `offline`, so check
`calagopus_server_status` and start it first rather than retrying the command.

### What files are there?

`mcp__calagopus__calagopus_server_files_tree` with `path` and `depth`. Keep `depth` small
(2–3) for orientation and descend only where it matters; `truncated: true` or a note about
unexpanded directories means raise `depth` for one subtree, not for the whole server.

### Move files

Both directions mirror the local/remote structure, like `scp -r`.

1. `mcp__calagopus__calagopus_server_download` or `..._upload` with **`dry_run: true`** first.
   Show the user the file list it returns when the request is more than a couple of files.
2. Then repeat the same call without `dry_run`.

Existing files are skipped by default on both sides, and the per-file report says so; add
`overwrite: true` only when the user asked to replace them. Prefer passing absolute paths for
`local_path` (relative paths resolve against the process working directory). Local paths must
stay inside the allowed directories reported by `calagopus_panel_info` — a refusal names the
allowed directories, and the fix is for the user to widen `CALAGOPUS_ALLOW_DIR` (or enable
`CALAGOPUS_AUTO_ALLOW_CWD` / `CALAGOPUS_ALLOW_ALL_DIR`), never to move the file elsewhere.

## Reading results

Every tool returns readable text plus the same data as structured content.

| Field | Meaning |
| --- | --- |
| `settled: false` (power) | The transition was still running at the end of the wait. Not a failure. When the note says the panel reported neither a state change nor a reset uptime, the panel stopped updating its state — say that instead of assuming the action worked. |
| `missing_capabilities` (status) | Actions this key cannot perform, each naming the permission it needs. |
| `truncated: true` (logs, tree) | A limit was hit: `max_chars` for text, `depth`/`max_entries` for the tree. |
| `short_of_request: true` (snapshot) | The panel's console buffer held fewer lines than were asked for. `written_lines` is what was saved; nothing failed. |
| `notes` (transfers, tree) | Directories that could not be listed, files skipped as symlinks, limits reached. |
| `[FAIL]` lines in a transfer report | Per-file failures with the reason; other files still transferred. |

## When a tool fails

The message is written to be actionable; pass its cause to the user rather than retrying
blindly.

| Message mentions | What to tell the user |
| --- | --- |
| `CALAGOPUS_API_KEY` / HTTP 401 | The key is wrong, expired, or disabled. Keys are shown once when created; it may need recreating in Account → API Keys. |
| HTTP 403 with a permission name | The key is valid but lacks that server permission — edit the key and grant it. Name the permission. |
| HTTP 404 `server not found` | The name or id is wrong, or the key has no access to that server. List the servers and confirm. |
| HTTP 409 `server is unavailable` | The server is suspended, installing, or transferring; the action is refused until it settles. |
| HTTP 429 | Rate limited — wait and retry. |
| `could not reach the Calagopus panel` | The panel URL is wrong or unreachable from this machine. |
| `outside the allowed area` | Local path sandbox; pass an absolute path inside an allowed directory, or ask the user to widen `CALAGOPUS_ALLOW_DIR` (or set `CALAGOPUS_AUTO_ALLOW_CWD=true` / `CALAGOPUS_ALLOW_ALL_DIR=true`). |
| `no `server` was given` | No default server is configured; pass `server`. |
| A console command fails with a server error | The container is probably stopped (`offline`): check its status and start it before resending. |

## Constraints to respect

- **The key's permissions are the real limit.** A key without `control.stop` cannot stop
  anything, and the panel refuses it — report that instead of trying another route.
- **`CALAGOPUS_READ_ONLY` may be on**, in which case the power, command and upload tools are
  not in the catalogue at all. If they are missing, that is why; the read-only tools still
  work.
- **Power actions and uploads change the user's server.** Send a power action or a console
  command when the request calls for it, and prefer `restart` over `kill`, which can lose
  unsaved data — mention that when it comes up.
- **Transfers touch the user's disk.** Keep them inside the sandbox, prefer `dry_run` for
  anything large, and leave `overwrite` off unless asked.
- **Snapshots write a file too.** Prefer passing an absolute `save_dir` inside an allowed
  directory (relative paths resolve against `cwd`); anything outside the allowed directories is
  refused. Overwriting a same-named snapshot is intended.
- **Never paste the API key into your reply.** Refer to it as "the configured key".
