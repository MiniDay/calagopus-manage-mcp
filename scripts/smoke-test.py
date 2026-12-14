#!/usr/bin/env python3
"""Drive the built calagopus-manage-mcp binary over MCP stdio.

Run with no panel arguments to test against the built-in mock. To run the
read-only checks against a real panel, pass --panel-url and --api-key.
"""

import argparse
from collections import deque
from contextlib import contextmanager, nullcontext, suppress
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
from queue import Empty, Queue
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic
from urllib.parse import parse_qsl, quote, unquote, urlsplit


REPO = Path(__file__).resolve().parent.parent
TIMEOUT = 120
MOCK_KEY = "c7sp_" + "s" * 43
MOCK_UUID = "123e4567-e89b-12d3-a456-426614174000"
MOCK_SHORT = "1a2b3c4d"
LARGE_FILE_SIZE = 70_000
MUTATING_TOOLS = {"server_power", "server_command", "server_upload"}
TOOLS = (
    "panel_info", "list_servers", "server_status", "server_power", "server_command",
    "server_logs", "server_snapshot_logs", "server_files_tree", "server_download", "server_upload",
)


def dir_prefix(directory):
    return directory.rstrip("/") + "/"


class MockPanel(HTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), MockHandler)
        self.url = f"http://127.0.0.1:{self.server_port}"
        self.files = {
            "/server.jar": b"jar-contents",
            "/motd.txt": b"hello from the mock panel",
            "/plugins/config.yml": b"enabled: true",
            "/plugins/essentials/data.yml": b"data",
            "/big.bin": b"z" * LARGE_FILE_SIZE,
        }
        self.dirs = {"/", "/plugins", "/plugins/essentials", "/world"}
        self.uploads = {}
        self.power = "offline"
        self.running_at = None
        self.commands = []
        self.logs = []
        self.patches = 0
        self.signed_downloads = []

    def children(self, directory):
        prefix = dir_prefix(directory)
        entries = {}
        for known in self.dirs:
            if known.startswith(prefix):
                name = known[len(prefix):].rstrip("/")
                if name and "/" not in name:
                    entries[name] = (True, 0)
        for path, contents in self.files.items():
            if path.startswith(prefix):
                name, separator, _ = path[len(prefix):].partition("/")
                if name:
                    entries[name] = (bool(separator), 0 if separator else len(contents))
        return [
            {
                "name": name, "directory": directory, "file": not directory,
                "symlink": False, "virtual": False, "size": size, "size_physical": size,
                "mode": "rwxr-xr-x" if directory else "rw-r--r--",
                "mime": "inode/directory" if directory else "text/plain",
                "editable": not directory,
                "modified": "2026-01-01T00:00:00Z", "created": "2026-01-01T00:00:00Z",
            }
            for name, (directory, size) in sorted(
                entries.items(), key=lambda entry: (not entry[1][0], entry[0])
            )
        ]

    def set_power(self, action):
        self.power = "starting" if action in {"start", "restart"} else "offline"
        self.running_at = monotonic() + 0.3 if self.power == "starting" else None

    def resources(self):
        if self.running_at is not None and monotonic() >= self.running_at:
            self.power = "running"
            self.running_at = None
        online = self.power == "running"
        return {
            "state": self.power,
            "memory_bytes": 910_000_000 if online else 0, "memory_limit_bytes": 4_294_967_296,
            "disk_bytes": 2048 if online else 1024, "cpu_absolute": 12.5 if online else 0,
            "cpu_limit_absolute": 200, "uptime": 7_200_000 if online else 0,
            "network": {"rx_bytes": 1_048_576, "rx_packets": 100, "tx_bytes": 524_288, "tx_packets": 50},
        }


MOCK_SERVER = {
    "uuid": MOCK_UUID, "uuid_short": MOCK_SHORT, "name": "Survival", "description": "mock server",
    "status": None, "is_suspended": False, "is_owner": True, "is_transferring": False,
    "permissions": [
        "control.start", "control.stop", "control.restart", "control.console",
        "control.read-console", "files.read", "files.read-content", "files.create",
    ],
    "allocation": {"ip": "10.0.0.5", "ip_alias": None, "port": 25565},
    "node_name": "node-1", "node_uuid": "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb",
    "location_name": "eu-1", "startup": "java -jar server.jar", "image": "java:21",
    "limits": {
        "cpu": 200, "memory": 4096, "swap": -1, "disk": 20480,
        "bandwidth": {"upload": 0, "download": 0},
    },
    "feature_limits": {"allocations": 1, "databases": 0, "backups": 0, "schedules": 1},
    "sftp_host": "sftp.example.com", "sftp_port": 2022,
}


class MockHandler(BaseHTTPRequestHandler):
    timeout = 10

    # The binary sends Content-Length for JSON requests and upload chunks.
    def read_body(self):
        return self.rfile.read(int(self.headers.get("Content-Length", 0)))

    def log_message(self, _format, *_args):
        pass

    def send(self, status, body=b"", *, upload_offset=None):
        if isinstance(body, bytes):
            content_type = "application/octet-stream"
        elif isinstance(body, str):
            content_type = "text/plain"
            body = body.encode("utf-8")
        else:
            content_type = "application/json"
            body = json.dumps(body).encode("utf-8")

        self.send_response(status)
        if status != 204:
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
        if upload_offset is not None:
            self.send_header("Upload-Offset", str(upload_offset))
        self.end_headers()
        if self.command != "HEAD" and body:
            self.wfile.write(body)

    def fail(self, status, message):
        self.send(status, {"errors": [message]})

    def handle_request(self):
        url = urlsplit(self.path)
        query = dict(parse_qsl(url.query, keep_blank_values=True))
        if not url.path.startswith("/api/client/"):
            self.handle_wings(url.path, query)
            return
        if self.headers.get("Authorization") != f"Bearer {MOCK_KEY}":
            self.fail(401, "unauthenticated: the API key is invalid")
            return

        body = self.read_body()
        payload = json.loads(body) if body else {}
        resource = url.path.removeprefix("/api/client")
        if resource == "/account":
            self.send(200, {"user": {
                "uuid": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "username": "testuser",
                "email": "test@example.com", "admin": False,
            }})
        elif resource == "/servers":
            search = query.get("search", "").lower()
            fields = (MOCK_SERVER["name"].lower(), MOCK_UUID, MOCK_SHORT)
            matches = [MOCK_SERVER] if any(search in field for field in fields) else []
            self.send(200, {"servers": {"total": len(matches), "per_page": 50, "page": 1, "data": matches}})
        else:
            match = re.fullmatch(r"/servers/([^/]+)(/.*)?", resource)
            if not match:
                self.fail(404, "unknown route")
                return
            identifier = unquote(match[1])
            if identifier != MOCK_SHORT and not MOCK_UUID.startswith(identifier):
                self.fail(404, "server not found")
                return
            self.handle_server(match[2] or "/", query, payload)

    do_GET = do_HEAD = do_POST = do_PATCH = handle_request

    def handle_server(self, resource, query, payload):
        panel = self.server
        if resource == "/":
            self.send(200, {"server": MOCK_SERVER})
        elif resource == "/resources":
            self.send(200, {"resources": panel.resources()})
        elif resource == "/power":
            panel.set_power(payload["action"])
            self.send(200, {})
        elif resource == "/command":
            command = payload["command"]
            panel.commands.append(command)
            panel.logs.extend((f"> {command}", "\x1b[32mThere are 2 of a max of 20 players online\x1b[0m"))
            self.send(200, {})
        elif resource == "/logs":
            count = int(query.get("lines", 100))
            self.send(200, "\n".join(panel.logs[-count:]))
        elif resource == "/files/list":
            entries = panel.children(query.get("directory", "/"))
            self.send(200, {
                "is_filesystem_primary": True, "is_filesystem_writable": True, "is_filesystem_fast": False,
                "entries": {"total": len(entries), "per_page": 100, "page": 1, "data": entries}, "uploads": [],
            })
        elif resource == "/files/stat":
            prefix = dir_prefix(payload.get("root") or "/")
            entries = []
            for name in payload.get("files", []):
                path = prefix + name
                if path in panel.files or path in panel.dirs:
                    directory = path not in panel.files
                    size = len(panel.files.get(path, b""))
                    entries.append({
                        "name": name, "directory": directory, "file": not directory,
                        "size": size, "size_physical": size,
                    })
            self.send(200, {"entries": entries})
        elif resource == "/files/create-directory":
            panel.dirs.add(dir_prefix(payload.get("root") or "/") + payload["name"])
            self.send(200, {})
        elif resource == "/files/contents":
            self.send_file(query.get("file"))
        elif resource == "/files/download":
            path = dir_prefix(query.get("root", "/")) + query.get("files", "")
            if path in panel.files:
                self.send(200, {"url": f"{panel.url}/download/file?token=signed&path={quote(path, safe='')}"})
            else:
                self.fail(404, "file not found")
        elif resource == "/files/upload":
            self.send(200, {"url": f"{panel.url}/upload/file?token=signed"})
        else:
            self.fail(404, "unknown route")

    def send_file(self, path):
        if path in self.server.files:
            self.send(200, self.server.files[path])
        else:
            self.fail(404, "file not found")

    def handle_wings(self, resource, query):
        panel = self.server
        if resource == "/download/file" and self.command == "GET":
            path = query.get("path")
            panel.signed_downloads.append(path)
            self.send_file(path)
            return
        if resource != "/upload/file" or self.command not in {"HEAD", "PATCH"}:
            self.fail(404, "not found")
            return

        key = (query.get("directory", "/"), query.get("file", ""))
        staged = panel.uploads.get(key, b"")
        if self.command == "HEAD":
            self.send(200, upload_offset=len(staged))
            return

        panel.patches += 1
        chunk = self.read_body()
        if int(self.headers.get("Upload-Offset", 0)) != len(staged):
            self.send(409, upload_offset=len(staged))
            return
        contents = staged + chunk
        if self.headers.get("Upload-Complete") == "?1":
            panel.uploads.pop(key, None)
            directory, name = key
            panel.files[dir_prefix(directory) + name] = contents
        else:
            panel.uploads[key] = contents
        self.send(204, upload_offset=len(contents))


@contextmanager
def mock_panel():
    with MockPanel() as panel:
        thread = Thread(target=panel.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
        thread.start()
        try:
            yield panel
        finally:
            panel.shutdown()
            thread.join()


@dataclass
class ToolResult:
    text: str
    structured: dict | None
    is_error: bool


class McpClient:
    def __init__(self, exe, env, cwd, show_output):
        self.show_output = show_output
        self.next_id = 1
        self.messages = Queue()
        self.stderr = deque(maxlen=8)
        self.protocol_error = None
        self.child = subprocess.Popen(
            [exe], env=env, cwd=cwd, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        # Drain both pipes concurrently. A blocking readline on a Windows pipe
        # cannot otherwise be used to enforce the per-request deadline.
        self.readers = [
            Thread(target=self.read_stdout, daemon=True),
            Thread(target=self.read_stderr, daemon=True),
        ]
        for reader in self.readers:
            reader.start()

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        with suppress(BrokenPipeError):
            self.child.stdin.close()
        try:
            self.child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.child.kill()
            self.child.wait()
        for reader in self.readers:
            reader.join()
        self.child.stdout.close()
        self.child.stderr.close()

    def read_stdout(self):
        try:
            for line in self.child.stdout:
                if not line.strip():
                    continue
                try:
                    message = json.loads(line)
                except ValueError:
                    message = None
                if isinstance(message, dict) and message.get("jsonrpc") == "2.0":
                    self.messages.put(message)
                elif self.protocol_error is None:
                    text = line.decode("utf-8", errors="replace").strip()
                    self.protocol_error = f"stdout carried a non-JSON-RPC line: {text[:200]}"
        finally:
            self.messages.put(None)

    def read_stderr(self):
        for line in self.child.stderr:
            self.stderr.append(line.decode("utf-8", errors="replace").rstrip("\r\n"))

    def send(self, message):
        wire = json.dumps({"jsonrpc": "2.0", **message}) + "\n"
        self.child.stdin.write(wire.encode("utf-8"))
        self.child.stdin.flush()

    def notify(self, method):
        self.send({"method": method})

    def request(self, method, params):
        request_id = self.next_id
        self.next_id += 1
        self.send({"id": request_id, "method": method, "params": params})
        deadline = monotonic() + TIMEOUT
        while (remaining := deadline - monotonic()) > 0:
            try:
                message = self.messages.get(timeout=remaining)
            except Empty:
                break
            if message is None:
                raise RuntimeError(f"the server closed stdout while waiting for {method}")
            if message.get("id") == request_id:
                if "error" in message:
                    raise RuntimeError(f"{method}: {json.dumps(message['error'])}")
                return message["result"]
        raise TimeoutError(f"{method} timed out after {TIMEOUT}s")

    def call_tool(self, name, **arguments):
        name = "calagopus_" + name
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        text = "\n".join(block["text"] for block in result.get("content", []) if block["type"] == "text")
        output = ToolResult(text, result.get("structuredContent"), result.get("isError") is True)
        if self.show_output:
            print(f"\n--- {name} {json.dumps(arguments)} ---")
            for line in text.splitlines():
                print(f"  {line}")
            if output.is_error:
                print("  (tool reported an error)")
        return output


class Report:
    def __init__(self, quiet):
        self.quiet = quiet
        self.passed = 0
        self.failures = []

    def check(self, label, condition, detail=""):
        if condition:
            self.passed += 1
            if not self.quiet:
                print(f"  ok    {label}")
            return
        failure = f"{label}\n        {detail}" if detail else label
        self.failures.append(failure)
        print(f"  FAIL  {failure}")

    def finish(self):
        print(f"\n{self.passed} passed, {len(self.failures)} failed")
        if self.failures:
            print("\nfailures:")
            for failure in self.failures:
                print(f"  - {failure}")
        return int(bool(self.failures))


def check_logs_and_tree(client, check, server_args, mock):
    print("\n[8] calagopus_server_logs")
    logs = client.call_tool("server_logs", lines=20, **server_args)
    check("server_logs succeeds", not logs.is_error, logs.text)
    check("server_logs returns structured content", logs.structured is not None, logs.text)
    if mock:
        raw_logs = client.call_tool("server_logs", lines=20, strip_ansi=False, **server_args)
        check("server_logs keeps ANSI when strip_ansi is false", "\x1b[" in raw_logs.text, raw_logs.text)
        check("server_logs strips ANSI by default", "\x1b[" not in logs.text, logs.text)

    print("\n[9] calagopus_server_snapshot_logs")
    snapshot = client.call_tool("server_snapshot_logs", lines=20, save_dir="logs", **server_args)
    check("snapshot_logs succeeds", not snapshot.is_error, snapshot.text)
    data = snapshot.structured or {}
    file_path = data.get("file_path")
    snapshot_path = Path(file_path) if isinstance(file_path, str) and file_path else None
    check("snapshot_logs returns an absolute path", snapshot_path and snapshot_path.is_absolute(), file_path)
    check("snapshot_logs wrote the file", snapshot_path and snapshot_path.is_file(), file_path)
    check(
        "snapshot_logs keeps the {server}-yyyy-mm-dd hh-mm-ss-sss.log name",
        snapshot_path and re.fullmatch(
            r".+-\d{4}-\d{2}-\d{2} \d{2}-\d{2}-\d{2}-\d{3}\.log", snapshot_path.name
        ),
        file_path,
    )
    check(
        "snapshot_logs reports the line counts",
        data.get("requested_lines") == 20 and type(data.get("written_lines")) is int,
        json.dumps(data)[:200],
    )
    captured_at = str(data.get("captured_at"))
    check(
        "snapshot_logs records a zoned capture time",
        re.fullmatch(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}(?:Z|[+-]\d{2}:\d{2})", captured_at),
        captured_at,
    )
    if mock:
        check(
            "snapshot_logs strips ANSI by default",
            snapshot_path and snapshot_path.is_file() and b"\x1b[" not in snapshot_path.read_bytes(),
            file_path,
        )
        abs_dir = snapshot_path.parent / "abs" if snapshot_path else None
        raw = client.call_tool(
            "server_snapshot_logs",
            lines=20,
            strip_ansi=False,
            save_dir=str(abs_dir) if abs_dir else "logs/raw",
            **server_args,
        )
        raw_path = (raw.structured or {}).get("file_path")
        check(
            "snapshot_logs accepts an absolute save_dir and keeps ANSI when strip_ansi is false",
            not raw.is_error and isinstance(raw_path, str) and Path(raw_path).is_file()
            and b"\x1b[" in Path(raw_path).read_bytes(),
            raw.text,
        )

    print("\n[10] calagopus_server_files_tree")
    tree = client.call_tool("server_files_tree", path="/", depth=3, **server_args)
    check("files_tree succeeds", not tree.is_error, tree.text)
    check("files_tree renders a tree", "├──" in tree.text or "└──" in tree.text, tree.text)
    if mock:
        check("files_tree lists the mock plugins directory", "plugins/" in tree.text, tree.text)


def check_transfers(client, check, mock, download_dir, upload_source):
    print("\n[11] calagopus_server_download (dry run, then real)")
    download_args = {"server": "Survival", "remote_path": "/plugins", "local_path": str(download_dir)}
    dry = client.call_tool("server_download", dry_run=True, **download_args)
    check("download dry run succeeds", not dry.is_error, dry.text)
    check("download dry run lists files", "config.yml" in dry.text, dry.text)
    check("download dry run writes nothing", not (download_dir / "plugins").exists(), dry.text)

    downloaded = client.call_tool("server_download", **download_args)
    check("download succeeds", not downloaded.is_error, downloaded.text)
    config = download_dir / "plugins" / "config.yml"
    check("downloaded file exists locally", config.is_file(), downloaded.text)
    if config.is_file():
        contents = config.read_bytes()
        check("downloaded bytes match the server", contents == b"enabled: true", repr(contents))

    big_path = download_dir / "big-copy.bin"
    big = client.call_tool("server_download", server="Survival", remote_path="/big.bin", local_path=str(big_path))
    check("large file download succeeds", not big.is_error, big.text)
    check(
        "large file download has the right size",
        big_path.is_file() and big_path.stat().st_size == LARGE_FILE_SIZE,
        big.text,
    )
    check("large file download uses the signed Wings URL", "/big.bin" in mock.signed_downloads, big.text)

    print("\n[12] calagopus_server_upload (dry run, then real)")
    patches_before = mock.patches
    upload_args = {"server": "Survival", "local_path": str(upload_source), "remote_path": "/config"}
    dry = client.call_tool("server_upload", dry_run=True, **upload_args)
    check("upload dry run succeeds", not dry.is_error, dry.text)
    check("upload dry run lists files", "a.txt" in dry.text, dry.text)
    check(
        "upload dry run sends nothing", mock.patches == patches_before,
        f"PATCH count changed from {patches_before} to {mock.patches}",
    )

    uploaded = client.call_tool("server_upload", **upload_args)
    check("upload succeeds", not uploaded.is_error, uploaded.text)
    remote_a = f"/config/{upload_source.name}/a.txt"
    remote_b = f"/config/{upload_source.name}/nested/b.txt"
    check("remote files exist after upload", remote_a in mock.files and remote_b in mock.files, ", ".join(mock.files))
    if remote_a in mock.files:
        check("uploaded bytes match", mock.files[remote_a] == b"alpha", repr(mock.files[remote_a]))
    patches = mock.patches - patches_before
    check("both files went over the wire", patches >= 2, f"{patches} PATCH request(s)")


def run_checks(client, check, panel_url, mock, server, download_dir, upload_source):
    print("\n[1] handshake")
    init = client.request("initialize", {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "calagopus-smoke", "version": "1.0.0"},
    })
    client.notify("notifications/initialized")
    server_info = init.get("serverInfo", {})
    check(
        "initialize returns server info", server_info.get("name") == "calagopus-manage-mcp",
        json.dumps(server_info),
    )
    check("server advertises tools", "tools" in init.get("capabilities", {}))

    print("\n[2] tool catalogue")
    tools = client.request("tools/list", {}).get("tools", [])
    catalog = {tool["name"]: tool for tool in tools}
    for name in TOOLS:
        if mock or name not in MUTATING_TOOLS:
            full_name = "calagopus_" + name
            check(f"tool {full_name} is listed", full_name in catalog)
    schema = catalog.get("calagopus_server_status", {}).get("inputSchema", {})
    check("tools carry an input schema", "properties" in schema, json.dumps(schema)[:200])

    print("\n[3] calagopus_panel_info")
    info = client.call_tool("panel_info")
    check("panel_info succeeds", not info.is_error, info.text)
    check("panel_info names the account", "testuser" in info.text or "Account" in info.text, info.text)
    check("panel_info reports the panel URL", re.sub(r"^https?://", "", panel_url) in info.text, info.text)

    print("\n[4] calagopus_list_servers")
    listed = client.call_tool("list_servers")
    check("list_servers succeeds", not listed.is_error, listed.text)
    if mock:
        check("list_servers finds the mock server", "Survival" in listed.text, listed.text)

    print("\n[5] calagopus_server_status")
    server_args = {"server": server} if server else {}
    status = client.call_tool("server_status", **server_args)
    check("server_status succeeds", not status.is_error, status.text)
    if mock:
        check("server_status reports the power state", "running" in status.text or "offline" in status.text, status.text)

        print("\n[6] calagopus_server_power")
        power = client.call_tool("server_power", server="Survival", action="start", wait_seconds=10)
        check("server_power succeeds", not power.is_error, power.text)
        check("server_power waited for the transition", (power.structured or {}).get("settled") is True, power.text)

        print("\n[7] calagopus_server_command")
        command = client.call_tool(
            "server_command", server="Survival", command="list", read_back_lines=10, read_back_delay_ms=0
        )
        check("server_command succeeds", not command.is_error, command.text)
        check("server_command reads the command's answer back", "players online" in command.text, command.text)
        check("the panel received the command", "list" in mock.commands, json.dumps(mock.commands))

    if mock or server:
        check_logs_and_tree(client, check, server_args, mock)
    if mock:
        check_transfers(client, check, mock, download_dir, upload_source)


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, help="path to the built executable")
    parser.add_argument("--panel-url", help="use a real panel in read-only mode")
    parser.add_argument("--api-key", help="API key for --panel-url")
    parser.add_argument("--server", help="server name or UUID")
    parser.add_argument("--local-root", type=Path, help="parent directory for a temporary workspace")
    parser.add_argument("--keep-going", action="store_true", help="keep checking after failed assertions (the default)")
    parser.add_argument("--quiet", action="store_true", help="hide passing assertions")
    parser.add_argument("--show-output", action="store_true", help="print tool output")
    args = parser.parse_args()
    if bool(args.panel_url) != bool(args.api_key):
        parser.error("--panel-url and --api-key must be supplied together")
    return args


def resolve_exe(explicit):
    if explicit is not None:
        return explicit.resolve()
    name = "calagopus-manage-mcp.exe" if os.name == "nt" else "calagopus-manage-mcp"
    release = REPO / "target" / "release" / name
    staged = REPO.parent / "dist" / name
    return staged if not release.is_file() and staged.is_file() else release


def main():
    args = parse_args()
    exe = resolve_exe(args.exe)
    if not exe.is_file():
        print(f"executable not found: {exe}\nBuild it first: cargo build --release", file=sys.stderr)
        return 2

    report = Report(args.quiet)
    client = None
    parent = (args.local_root or REPO / "target").resolve()
    try:
        parent.mkdir(parents=True, exist_ok=True)
        panel_context = nullcontext() if args.panel_url else mock_panel()
        with panel_context as mock, TemporaryDirectory(prefix="calagopus-manage-mcp-smoke-", dir=parent) as scratch:
            local_root = Path(scratch)
            download_dir = local_root / "downloads"
            upload_source = local_root / "upload-me"
            download_dir.mkdir()
            (upload_source / "nested").mkdir(parents=True)
            (upload_source / "a.txt").write_bytes(b"alpha")
            (upload_source / "nested" / "b.txt").write_bytes(b"bravo")

            panel_url = mock.url if mock else args.panel_url
            if mock:
                print(f"mock panel listening on {panel_url}")
            else:
                print(f"using the real panel at {panel_url}")
            env = {
                **os.environ,
                "CALAGOPUS_URL": panel_url,
                "CALAGOPUS_API_KEY": MOCK_KEY if mock else args.api_key,
                "CALAGOPUS_ALLOW_DIR": str(local_root),
                "CALAGOPUS_LOG": "warn",
                "CALAGOPUS_READ_ONLY": "false" if mock else "true",
            }
            if mock:
                env["CALAGOPUS_DEFAULT_SERVER"] = "Survival"
                # Keep the fixture small while exercising the signed download path.
                env["CALAGOPUS_INLINE_DOWNLOAD_LIMIT_BYTES"] = str(64 * 1024)

            print("\n[0] calagopus-manage-mcp --check")
            check_run = subprocess.run(
                [exe, "--check"], env=env, cwd=local_root, timeout=TIMEOUT,
                stdin=subprocess.DEVNULL, capture_output=True, encoding="utf-8", errors="replace",
            )
            diagnostics = f"exit {check_run.returncode}\n{check_run.stdout}{check_run.stderr}"
            report.check("--check exits successfully", check_run.returncode == 0, diagnostics)
            report.check("--check authenticates against the panel", "OK" in check_run.stdout, diagnostics)
            report.check("the API key format is recognised", "does not match" not in check_run.stdout, diagnostics)

            with McpClient(exe, env, local_root, args.show_output) as client:
                run_checks(client, report.check, panel_url, mock, args.server, download_dir, upload_source)

            print("\n[13] protocol hygiene")
            report.check("stdout carried only JSON-RPC", client.protocol_error is None, client.protocol_error)
    except (OSError, RuntimeError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        report.check(f"unexpected failure: {error}", False)
        if client:
            print(f"  server exit code: {client.child.returncode}", file=sys.stderr)
            for line in client.stderr:
                print(f"  [server] {line}", file=sys.stderr)
    return report.finish()


if __name__ == "__main__":
    # Preserve Unicode tool output when stdout is redirected on Windows.
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")
    raise SystemExit(main())
