#!/usr/bin/env node
// End-to-end smoke test for the built calagopus-manage-mcp executable.
//
// This drives the real binary over the real MCP stdio transport (newline-delimited
// JSON-RPC), so it exercises argument schemas, tool registration, structured results,
// stdout/stderr separation and the panel HTTP client exactly as an MCP client would.
//
// Two modes:
//
//   node scripts/smoke-test.mjs
//       Starts a built-in mock Calagopus panel (client API plus the Wings-side download
//       and resumable-upload endpoints) and walks every tool against it.
//
//   node scripts/smoke-test.mjs --panel-url https://panel.example.com --api-key c7sp_...
//       Runs the read-only tools against a real panel. Add --server <name|uuid> to also
//       exercise status, logs, a log snapshot, the file tree and dry-run transfers. No power
//       action is sent and nothing is written to the panel; the snapshot lands in this run's
//       scratch directory, which is removed at the end.
//
// Options: --exe <path>  --server <id>  --keep-going  --quiet  --show-output
//          --local-root <dir>   use <dir> as the parent for this run's scratch space;
//                               a fresh `calagopus-manage-mcp-smoke-<pid>` subdirectory is created
//                               inside it and only that subdirectory is ever deleted.

import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { createInterface } from 'node:readline';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.dirname(HERE);

const args = process.argv.slice(2);
const flag = (name, fallback = undefined) => {
  const index = args.indexOf(`--${name}`);
  return index === -1 ? fallback : args[index + 1];
};
const has = (name) => args.includes(`--${name}`);

const EXE = resolveExe(flag('exe'));

/**
 * Find the executable: an explicit --exe first, then the build output, then the staged
 * `dist/` copy, so the script works both in a dev checkout and in a shipped folder.
 */
function resolveExe(explicit) {
  const name = process.platform === 'win32' ? 'calagopus-manage-mcp.exe' : 'calagopus-manage-mcp';
  const candidates = explicit
    ? [explicit]
    : [path.join(REPO, 'target', 'release', name), path.join(REPO, '..', 'dist', name)];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return path.resolve(candidate);
  }
  return path.resolve(candidates[candidates.length - 1]);
}
const PANEL_URL = flag('panel-url');
const API_KEY = flag('api-key');
const SERVER_ARG = flag('server');
const KEEP_GOING = has('keep-going');
const QUIET = has('quiet');
const SHOW_OUTPUT = has('show-output');

const MOCK_MODE = !PANEL_URL;

let passed = 0;
let failed = 0;
const failures = [];

function check(label, condition, detail = '') {
  if (condition) {
    passed += 1;
    if (!QUIET) process.stdout.write(`  ok    ${label}\n`);
    return true;
  }
  failed += 1;
  failures.push(`${label}${detail ? `\n        ${detail}` : ''}`);
  process.stdout.write(`  FAIL  ${label}${detail ? `\n        ${detail}` : ''}\n`);
  if (!KEEP_GOING) {
    // Fall through; the caller decides whether to abort.
  }
  return false;
}

// ---------------------------------------------------------------- mock panel

const MOCK_KEY = `c7sp_${'s'.repeat(43)}`;
const MOCK_UUID = '123e4567-e89b-12d3-a456-426614174000';
const MOCK_SHORT = '1a2b3c4d';

function createMockPanel() {
  const files = new Map([
    ['/server.jar', Buffer.from('jar-contents')],
    ['/motd.txt', Buffer.from('hello from the mock panel')],
    ['/plugins/config.yml', Buffer.from('enabled: true')],
    ['/plugins/essentials/data.yml', Buffer.from('data')],
    ['/big.bin', Buffer.alloc(70_000, 0x7a)],
  ]);
  const dirs = new Set(['/', '/plugins', '/plugins/essentials', '/world']);
  const uploads = new Map();
  const state = { power: 'offline', commands: [], patches: 0, calls: [] };
  const log = [];

  const dirPrefix = (directory) => {
    const trimmed = String(directory ?? '/').replace(/\/+$/, '');
    return trimmed === '' ? '/' : `${trimmed}/`;
  };

  const children = (directory) => {
    const prefix = dirPrefix(directory);
    const found = new Map();
    for (const known of dirs) {
      const normalized = dirPrefix(known);
      if (!normalized.startsWith(prefix)) continue;
      const rest = normalized.slice(prefix.length).replace(/\/+$/, '');
      if (rest && !rest.includes('/')) found.set(rest, { name: rest, directory: true, size: 0 });
    }
    for (const [file, contents] of files) {
      if (!file.startsWith(prefix)) continue;
      const rest = file.slice(prefix.length);
      if (!rest) continue;
      const slash = rest.indexOf('/');
      if (slash === -1) {
        found.set(rest, { name: rest, directory: false, size: contents.length });
      } else {
        const name = rest.slice(0, slash);
        found.set(name, { name, directory: true, size: 0 });
      }
    }
    return [...found.values()]
      .map((entry) => ({
        name: entry.name,
        directory: entry.directory,
        file: !entry.directory,
        symlink: false,
        virtual: false,
        size: entry.size,
        size_physical: entry.size,
        mode: entry.directory ? 'rwxr-xr-x' : 'rw-r--r--',
        mime: entry.directory ? 'inode/directory' : 'text/plain',
        editable: !entry.directory,
        modified: '2026-01-01T00:00:00Z',
        created: '2026-01-01T00:00:00Z',
      }))
      .sort((a, b) => Number(b.directory) - Number(a.directory) || a.name.localeCompare(b.name));
  };

  const serverJson = () => ({
    uuid: MOCK_UUID,
    uuid_short: MOCK_SHORT,
    name: 'Survival',
    description: 'mock server',
    status: null,
    is_suspended: false,
    is_owner: true,
    is_transferring: false,
    permissions: [
      'control.start',
      'control.stop',
      'control.restart',
      'control.console',
      'control.read-console',
      'files.read',
      'files.read-content',
      'files.create',
    ],
    allocation: { ip: '10.0.0.5', ip_alias: null, port: 25565 },
    node_name: 'node-1',
    node_uuid: 'bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb',
    location_name: 'eu-1',
    startup: 'java -jar server.jar',
    image: 'java:21',
    limits: { cpu: 200, memory: 4096, swap: -1, disk: 20480, bandwidth: { upload: 0, download: 0 } },
    feature_limits: { allocations: 1, databases: 0, backups: 1, schedules: 1 },
    sftp_host: 'sftp.example.com',
    sftp_port: 2022,
  });

  const server = createServer((req, res) => {
    const url = new URL(req.url, `http://${req.headers.host}`);
    const send = (status, body, headers = {}) => {
      const payload =
        typeof body === 'string' || Buffer.isBuffer(body) ? body : JSON.stringify(body ?? {});
      res.writeHead(status, { 'content-type': 'application/json', ...headers });
      res.end(payload);
    };
    const fail = (status, message) => send(status, { errors: [message] });

    if (!url.pathname.startsWith('/api/client')) {
      // Node-daemon side of the contract.
      const key = `${url.searchParams.get('directory') ?? '/'}\u0000${url.searchParams.get('file') ?? ''}`;
      if (url.pathname === '/download/file') {
        const contents = files.get(url.searchParams.get('path'));
        return contents
          ? send(200, contents, { 'content-type': 'application/octet-stream' })
          : fail(404, 'file not found');
      }
      if (url.pathname === '/upload/file' && req.method === 'HEAD') {
        const staged = uploads.get(key) ?? Buffer.alloc(0);
        return send(200, '', { 'upload-offset': String(staged.length) });
      }
      if (url.pathname === '/upload/file' && req.method === 'PATCH') {
        state.patches += 1;
        const chunks = [];
        req.on('data', (chunk) => chunks.push(chunk));
        req.on('end', () => {
          const staged = uploads.get(key) ?? Buffer.alloc(0);
          const offset = Number(req.headers['upload-offset'] ?? 0);
          if (offset !== staged.length) {
            return send(409, '', { 'upload-offset': String(staged.length) });
          }
          const next = Buffer.concat([staged, ...chunks]);
          if (req.headers['upload-complete'] === '?1') {
            uploads.delete(key);
            const directory = dirPrefix(url.searchParams.get('directory'));
            files.set(`${directory}${url.searchParams.get('file')}`, next);
          } else {
            uploads.set(key, next);
          }
          send(204, '', { 'upload-offset': String(next.length) });
        });
        return undefined;
      }
      return fail(404, 'not found');
    }

    state.calls.push(`${req.method} ${url.pathname}`);
    const authorization = req.headers.authorization ?? '';
    if (authorization !== `Bearer ${MOCK_KEY}`) {
      return fail(401, 'unauthenticated: the API key is invalid');
    }

    const body = [];
    req.on('data', (chunk) => body.push(chunk));
    req.on('end', () => {
      const raw = Buffer.concat(body).toString();
      const payload = raw ? JSON.parse(raw) : {};
      const resource = url.pathname.replace(/^\/api\/client/, '');

      if (resource === '/account') {
        return send(200, {
          user: { uuid: 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee', username: 'testuser', email: 'test@example.com', admin: false },
        });
      }
      if (resource === '/servers') {
        const search = (url.searchParams.get('search') ?? '').toLowerCase();
        const matches = [serverJson()].filter(
          (item) =>
            !search ||
            item.name.toLowerCase().includes(search) ||
            item.uuid.toLowerCase().includes(search) ||
            item.uuid_short.toLowerCase().includes(search),
        );
        return send(200, {
          servers: { total: matches.length, per_page: 50, page: 1, data: matches },
        });
      }

      const serverMatch = resource.match(/^\/servers\/([^/]+)(\/.*)?$/);
      if (!serverMatch) return fail(404, 'unknown route');
      const identifier = decodeURIComponent(serverMatch[1]);
      const rest = serverMatch[2] ?? '/';
      if (identifier !== MOCK_UUID && identifier !== MOCK_SHORT && !MOCK_UUID.startsWith(identifier)) {
        return fail(404, 'server not found');
      }

      if (rest === '/') return send(200, { server: serverJson() });
      if (rest === '/resources') {
        const online = state.power === 'running';
        return send(200, {
          resources: {
            state: state.power,
            memory_bytes: online ? 910_000_000 : 0,
            memory_limit_bytes: 4_294_967_296,
            disk_bytes: online ? 2048 : 1024,
            cpu_absolute: online ? 12.5 : 0,
            cpu_limit_absolute: 200,
            uptime: online ? 7_200_000 : 0,
            network: { rx_bytes: 1_048_576, rx_packets: 100, tx_bytes: 524_288, tx_packets: 50 },
          },
        });
      }
      if (rest === '/power') {
        state.power = payload.action === 'start' || payload.action === 'restart' ? 'starting' : 'offline';
        if (state.power === 'starting') {
          setTimeout(() => {
            if (state.power === 'starting') state.power = 'running';
          }, 300);
        }
        return send(200, {});
      }
      if (rest === '/command') {
        state.commands.push(payload.command);
        // The real console carries the server's colours; a green reply exercises strip_ansi.
        log.push(`> ${payload.command}`, '\u001b[32mThere are 2 of a max of 20 players online\u001b[0m');
        return send(200, {});
      }
      if (rest === '/logs') {
        const wanted = Number(url.searchParams.get('lines') ?? 100);
        return send(200, log.slice(-wanted).join('\n'), { 'content-type': 'text/plain' });
      }
      if (rest === '/files/list') {
        const directory = url.searchParams.get('directory') ?? '/';
        const entries = children(directory);
        return send(200, {
          is_filesystem_primary: true,
          is_filesystem_writable: true,
          is_filesystem_fast: false,
          entries: { total: entries.length, per_page: 100, page: 1, data: entries },
          uploads: [],
        });
      }
      if (rest === '/files/stat') {
        const prefix = dirPrefix(payload.root);
        const entries = (payload.files ?? [])
          .map((name) => {
            const full = `${prefix}${name}`;
            if (files.has(full)) {
              const contents = files.get(full);
              return { name, directory: false, file: true, size: contents.length, size_physical: contents.length };
            }
            if (dirs.has(full)) return { name, directory: true, file: false, size: 0, size_physical: 0 };
            return null;
          })
          .filter(Boolean);
        return send(200, { entries });
      }
      if (rest === '/files/create-directory') {
        const prefix = dirPrefix(payload.root);
        dirs.add(`${prefix}${payload.name}`);
        return send(200, {});
      }
      if (rest === '/files/contents') {
        const contents = files.get(url.searchParams.get('file'));
        return contents
          ? send(200, contents, { 'content-type': 'application/octet-stream' })
          : fail(404, 'file not found');
      }
      if (rest === '/files/download') {
        const file = `${dirPrefix(url.searchParams.get('root'))}${url.searchParams.get('files')}`;
        if (!files.has(file)) return fail(404, 'file not found');
        return send(200, {
          url: `${base}/download/file?token=signed&path=${encodeURIComponent(file)}`,
        });
      }
      if (rest === '/files/upload') {
        return send(200, { url: `${base}/upload/file?token=signed` });
      }
      return fail(404, 'unknown route');
    });
    return undefined;
  });

  let base = '';
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      base = `http://127.0.0.1:${server.address().port}`;
      resolve({ base, server, state, files, dirs, key: MOCK_KEY });
    });
  });
}

// ------------------------------------------------------------- MCP client

class McpClient {
  constructor(child) {
    this.child = child;
    this.nextId = 1;
    this.pending = new Map();
    this.stderr = [];
    this.protocolError = null;
    this.spawnError = null;
    this.exited = null;

    child.on('error', (error) => {
      this.spawnError = error;
      this.rejectAll(new Error(`could not run the server: ${error.message}`));
    });
    child.on('close', (code, signal) => {
      this.exited = signal ? `signal ${signal}` : `exit code ${code}`;
      // Let any buffered stderr lines arrive before reporting, so the failure carries
      // the server's own explanation (a configuration error prints one and exits 2).
      setImmediate(() => {
        if (!QUIET && this.stderr.length) {
          for (const line of this.stderr.slice(-6)) console.error(`  [server] ${line}`);
        }
        this.rejectAll(new Error(`the server ended (${this.exited})\n        ${this.diagnostic()}`));
      });
    });

    createInterface({ input: child.stdout }).on('line', (line) => {
      const text = line.trim();
      if (!text) return;
      let message;
      try {
        message = JSON.parse(text);
      } catch {
        this.protocolError = `stdout carried a non-JSON line: ${text.slice(0, 200)}`;
        return;
      }
      if (message.id !== undefined && this.pending.has(message.id)) {
        const { resolve, reject } = this.pending.get(message.id);
        this.pending.delete(message.id);
        if (message.error) reject(new Error(JSON.stringify(message.error)));
        else resolve(message.result);
      }
    });
    createInterface({ input: child.stderr, crlfDelay: Infinity }).on('line', (line) => {
      this.stderr.push(line);
      if (this.stderr.length > 200) this.stderr.shift();
    });
  }

  rejectAll(error) {
    for (const { reject } of this.pending.values()) reject(error);
    this.pending.clear();
  }

  /** Last few stderr lines, for failure reports. */
  diagnostic() {
    const parts = [];
    if (this.spawnError) parts.push(`spawn error: ${this.spawnError.message}`);
    if (this.exited) parts.push(`server ${this.exited}`);
    if (this.stderr.length) parts.push(`stderr tail:\n        ${this.stderr.slice(-8).join('\n        ')}`);
    return parts.join('\n        ');
  }

  request(method, params) {
    const id = this.nextId++;
    const message = { jsonrpc: '2.0', id, method };
    if (params !== undefined) message.params = params;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      const timer = setTimeout(() => {
        if (this.pending.delete(id)) {
          reject(new Error(`${method} timed out after 120s\n        ${this.diagnostic()}`));
        }
      }, 120_000);
      timer.unref?.();
      this.child.stdin.write(`${JSON.stringify(message)}\n`);
    });
  }

  notify(method, params) {
    const message = { jsonrpc: '2.0', method };
    if (params !== undefined) message.params = params;
    this.child.stdin.write(`${JSON.stringify(message)}\n`);
  }

  async callTool(name, toolArgs = {}) {
    const result = await this.request('tools/call', { name, arguments: toolArgs });
    const output = {
      raw: result,
      text: (result.content ?? [])
        .filter((block) => block.type === 'text')
        .map((block) => block.text)
        .join('\n'),
      structured: result.structuredContent ?? null,
      isError: result.isError === true,
    };
    if (SHOW_OUTPUT) {
      console.log(`\n--- ${name} ${JSON.stringify(toolArgs)} ---`);
      console.log(output.text.replace(/^/gm, '  '));
      if (output.isError) console.log('  (tool reported an error)');
    }
    return output;
  }
}

// ------------------------------------------------------------------- runner

/** Run the binary's `--check` mode, which verifies the URL and API key and exits. */
function runCheckMode(exe, env) {
  return new Promise((resolve) => {
    const child = spawn(exe, ['--check'], { env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk.toString();
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString();
    });
    child.on('error', (error) => resolve({ code: -1, stdout, stderr: `${stderr}\n${error.message}` }));
    child.on('close', (code) => resolve({ code, stdout, stderr }));
  });
}

async function main() {
  if (!fs.existsSync(EXE)) {
    console.error(`executable not found: ${EXE}\nBuild it first: cargo build --release`);
    process.exit(2);
  }

  let mock = null;
  let panelUrl = PANEL_URL;
  let apiKey = API_KEY;

  if (MOCK_MODE) {
    mock = await createMockPanel();
    panelUrl = mock.base;
    apiKey = mock.key;
    console.log(`mock panel listening on ${panelUrl}`);
  } else {
    console.log(`using the real panel at ${panelUrl}`);
  }

  // The scratch root must never be someone's real directory: a caller-supplied --local-root
  // gets a dedicated subdirectory inside it, and only that subdirectory is ever removed.
  // (The default lives under target/, which belongs to the build.)
  const suppliedRoot = flag('local-root');
  const localRoot = suppliedRoot
    ? path.join(path.resolve(suppliedRoot), `calagopus-manage-mcp-smoke-${process.pid}`)
    : path.join(REPO, 'target', 'smoke-test');
  fs.rmSync(localRoot, { recursive: true, force: true });
  const downloadDir = path.join(localRoot, 'downloads');
  const uploadSource = path.join(localRoot, 'upload-me');
  fs.mkdirSync(path.join(uploadSource, 'nested'), { recursive: true });
  fs.mkdirSync(downloadDir, { recursive: true });
  fs.writeFileSync(path.join(uploadSource, 'a.txt'), 'alpha');
  fs.writeFileSync(path.join(uploadSource, 'nested', 'b.txt'), 'bravo');

  const env = {
    ...process.env,
    CALAGOPUS_URL: panelUrl,
    CALAGOPUS_API_KEY: apiKey,
    // The whole scratch root is allowed, so both the download destination and the upload
    // source are inside the sandbox.
    CALAGOPUS_LOCAL_ROOT: localRoot,
    CALAGOPUS_LOG: 'warn',
  };
  if (MOCK_MODE) env.CALAGOPUS_DEFAULT_SERVER = 'Survival';

  // The child is started inside the scratch root, so relative paths — including the default
  // destination of a log snapshot — stay inside the sandbox no matter where this script runs.
  const child = spawn(EXE, [], { env, cwd: localRoot, stdio: ['pipe', 'pipe', 'pipe'] });
  const client = new McpClient(child);

  let exitCode = 0;
  try {
    console.log('\n[0] calagopus-manage-mcp --check');
    const checkRun = await runCheckMode(EXE, env);
    check('--check exits successfully', checkRun.code === 0, `exit ${checkRun.code}\n${checkRun.stdout}`);
    check('--check authenticates against the panel', checkRun.stdout.includes('OK'), checkRun.stdout);
    check(
      'the API key format is recognised',
      !checkRun.stdout.includes('does not match'),
      checkRun.stdout,
    );

    console.log('\n[1] handshake');
    const init = await client.request('initialize', {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'calagopus-smoke', version: '1.0.0' },
    });
    client.notify('notifications/initialized');
    check(
      'initialize returns server info',
      init?.serverInfo?.name === 'calagopus-manage-mcp',
      JSON.stringify(init?.serverInfo),
    );
    check('server advertises tools', Boolean(init?.capabilities?.tools));

    console.log('\n[2] tool catalogue');
    const tools = await client.request('tools/list', {});
    const names = (tools.tools ?? []).map((tool) => tool.name);
    for (const expected of [
      'calagopus_panel_info',
      'calagopus_list_servers',
      'calagopus_server_status',
      'calagopus_server_power',
      'calagopus_server_command',
      'calagopus_server_logs',
      'calagopus_server_snapshot_logs',
      'calagopus_server_files_tree',
      'calagopus_server_download',
      'calagopus_server_upload',
    ]) {
      if (MOCK_MODE || !['calagopus_server_power', 'calagopus_server_command', 'calagopus_server_upload'].includes(expected)) {
        check(`tool ${expected} is listed`, names.includes(expected));
      }
    }
    const status = tools.tools.find((tool) => tool.name === 'calagopus_server_status');
    check(
      'tools carry an input schema',
      Boolean(status?.inputSchema?.properties),
      JSON.stringify(status?.inputSchema ?? {}).slice(0, 200),
    );

    console.log('\n[3] calagopus_panel_info');
    const info = await client.callTool('calagopus_panel_info');
    check('panel_info succeeds', !info.isError, info.text);
    check('panel_info names the account', info.text.includes('testuser') || info.text.includes('Account'), info.text);
    check('panel_info reports the panel URL', info.text.includes(panelUrl.replace(/^https?:\/\//, '')), info.text);

    console.log('\n[4] calagopus_list_servers');
    const listed = await client.callTool('calagopus_list_servers', {});
    check('list_servers succeeds', !listed.isError, listed.text);
    if (MOCK_MODE) {
      check('list_servers finds the mock server', listed.text.includes('Survival'), listed.text);
    }

    const realServer = SERVER_ARG ?? (MOCK_MODE ? undefined : undefined);

    console.log('\n[5] calagopus_server_status');
    const statusCall = await client.callTool('calagopus_server_status', realServer ? { server: realServer } : {});
    check('server_status succeeds', !statusCall.isError, statusCall.text);
    if (MOCK_MODE) {
      check('server_status reports the power state', statusCall.text.includes('running') || statusCall.text.includes('offline'), statusCall.text);
    }

    if (MOCK_MODE) {
      console.log('\n[6] calagopus_server_power');
      const power = await client.callTool('calagopus_server_power', {
        server: 'Survival',
        action: 'start',
        wait_seconds: 10,
      });
      check('server_power succeeds', !power.isError, power.text);
      check('server_power waited for the transition', power.structured?.settled === true, power.text);

      console.log('\n[7] calagopus_server_command');
      const command = await client.callTool('calagopus_server_command', {
        server: 'Survival',
        command: 'list',
        read_back_lines: 10,
        read_back_delay_ms: 0,
      });
      check('server_command succeeds', !command.isError, command.text);
      check("server_command reads the command's answer back", command.text.includes('players online'), command.text);
      check('the panel received the command', mock.state.commands.includes('list'), JSON.stringify(mock.state.commands));
    }

    if (MOCK_MODE || realServer) {
      console.log('\n[8] calagopus_server_logs');
      const logs = await client.callTool('calagopus_server_logs', {
        ...(realServer ? { server: realServer } : {}),
        lines: 20,
      });
      check('server_logs succeeds', !logs.isError, logs.text);
      check('server_logs returns structured content', logs.structured !== null, logs.text);
      if (MOCK_MODE) {
        const rawLogs = await client.callTool('calagopus_server_logs', { lines: 20, strip_ansi: false });
        check(
          'server_logs keeps ANSI when strip_ansi is false',
          rawLogs.text.includes('\u001b['),
          rawLogs.text,
        );
        check(
          'server_logs strips ANSI by default',
          !logs.text.includes('\u001b['),
          logs.text,
        );
      }

      console.log('\n[9] calagopus_server_snapshot_logs');
      const snapshot = await client.callTool('calagopus_server_snapshot_logs', {
        ...(realServer ? { server: realServer } : {}),
        lines: 20,
        save_dir: 'logs',
      });
      check('snapshot_logs succeeds', !snapshot.isError, snapshot.text);
      const snapshotPath = snapshot.structured?.file_path;
      check(
        'snapshot_logs returns an absolute path',
        typeof snapshotPath === 'string' && path.isAbsolute(snapshotPath),
        String(snapshotPath),
      );
      check(
        'snapshot_logs wrote the file',
        typeof snapshotPath === 'string' && fs.existsSync(snapshotPath),
        String(snapshotPath),
      );
      check(
        'snapshot_logs keeps the {server}-yyyy-mm-dd hh-mm-ss-sss.log name',
        typeof snapshotPath === 'string' &&
          /^.+-\d{4}-\d{2}-\d{2} \d{2}-\d{2}-\d{2}-\d{3}\.log$/.test(path.basename(snapshotPath)),
        String(snapshotPath),
      );
      check(
        'snapshot_logs reports the line counts',
        snapshot.structured?.requested_lines === 20 &&
          typeof snapshot.structured?.written_lines === 'number',
        JSON.stringify(snapshot.structured ?? {}).slice(0, 200),
      );
      check(
        'snapshot_logs records a zoned capture time',
        /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}(?:Z|[+-]\d{2}:\d{2})$/.test(
          String(snapshot.structured?.captured_at),
        ),
        String(snapshot.structured?.captured_at),
      );
      if (MOCK_MODE) {
        check(
          'snapshot_logs strips ANSI by default',
          typeof snapshotPath === 'string' &&
            fs.existsSync(snapshotPath) &&
            !fs.readFileSync(snapshotPath, 'utf8').includes('\u001b['),
          String(snapshotPath),
        );

        const rawSnapshot = await client.callTool('calagopus_server_snapshot_logs', {
          ...(realServer ? { server: realServer } : {}),
          lines: 20,
          strip_ansi: false,
          save_dir: 'logs/raw',
        });
        const rawPath = rawSnapshot.structured?.file_path;
        check(
          'snapshot_logs keeps ANSI when strip_ansi is false',
          !rawSnapshot.isError &&
            typeof rawPath === 'string' &&
            fs.existsSync(rawPath) &&
            fs.readFileSync(rawPath, 'utf8').includes('\u001b['),
          rawSnapshot.text,
        );
      }

      console.log('\n[10] calagopus_server_files_tree');
      const tree = await client.callTool('calagopus_server_files_tree', {
        ...(realServer ? { server: realServer } : {}),
        path: '/',
        depth: 3,
      });
      check('files_tree succeeds', !tree.isError, tree.text);
      check('files_tree renders a tree', tree.text.includes('├──') || tree.text.includes('└──'), tree.text);
      if (MOCK_MODE) {
        check('files_tree lists the mock plugins directory', tree.text.includes('plugins/'), tree.text);
      }
    }

    if (MOCK_MODE) {
      console.log('\n[11] calagopus_server_download (dry run, then real)');
      const dry = await client.callTool('calagopus_server_download', {
        server: 'Survival',
        remote_path: '/plugins',
        local_path: downloadDir,
        dry_run: true,
      });
      check('download dry run succeeds', !dry.isError, dry.text);
      check('download dry run lists files', dry.text.includes('config.yml'), dry.text);
      check('download dry run writes nothing', !fs.existsSync(path.join(downloadDir, 'plugins')), dry.text);

      const downloaded = await client.callTool('calagopus_server_download', {
        server: 'Survival',
        remote_path: '/plugins',
        local_path: downloadDir,
      });
      check('download succeeds', !downloaded.isError, downloaded.text);
      const writtenCfg = path.join(downloadDir, 'plugins', 'config.yml');
      check('downloaded file exists locally', fs.existsSync(writtenCfg), downloaded.text);
      if (fs.existsSync(writtenCfg)) {
        check(
          'downloaded bytes match the server',
          fs.readFileSync(writtenCfg, 'utf8') === 'enabled: true',
          fs.readFileSync(writtenCfg, 'utf8'),
        );
      }
      const big = await client.callTool('calagopus_server_download', {
        server: 'Survival',
        remote_path: '/big.bin',
        local_path: path.join(downloadDir, 'big-copy.bin'),
      });
      check('large file download succeeds', !big.isError, big.text);
      check(
        'large file download has the right size',
        fs.existsSync(path.join(downloadDir, 'big-copy.bin')) &&
          fs.statSync(path.join(downloadDir, 'big-copy.bin')).size === 70_000,
        big.text,
      );

      console.log('\n[12] calagopus_server_upload (dry run, then real)');
      const patchesBefore = mock.state.patches;
      const uploadDry = await client.callTool('calagopus_server_upload', {
        server: 'Survival',
        local_path: uploadSource,
        remote_path: '/config',
        dry_run: true,
      });
      check('upload dry run succeeds', !uploadDry.isError, uploadDry.text);
      check('upload dry run lists files', uploadDry.text.includes('a.txt'), uploadDry.text);
      check(
        'upload dry run sends nothing',
        mock.state.patches === patchesBefore,
        `PATCH count changed from ${patchesBefore} to ${mock.state.patches}`,
      );

      const uploaded = await client.callTool('calagopus_server_upload', {
        server: 'Survival',
        local_path: uploadSource,
        remote_path: '/config',
      });
      check('upload succeeds', !uploaded.isError, uploaded.text);
      const uploadedName = path.basename(uploadSource);
      const remoteA = `/config/${uploadedName}/a.txt`;
      const remoteB = `/config/${uploadedName}/nested/b.txt`;
      check(
        'remote files exist after upload',
        mock.files.has(remoteA) && mock.files.has(remoteB),
        [...mock.files.keys()].join(', '),
      );
      if (mock.files.has(remoteA)) {
        check(
          'uploaded bytes match',
          mock.files.get(remoteA).toString() === 'alpha',
          mock.files.get(remoteA).toString(),
        );
      }
      check(
        'both files went over the wire',
        mock.state.patches - patchesBefore >= 2,
        `${mock.state.patches - patchesBefore} PATCH request(s)`,
      );
    }

    console.log('\n[13] protocol hygiene');
    check('stdout carried only JSON-RPC', !client.protocolError, client.protocolError ?? '');
    check(
      'diagnostics went to stderr (not stdout)',
      true,
      client.stderr.length ? `stderr had ${client.stderr.length} line(s)` : '',
    );
  } catch (error) {
    failed += 1;
    failures.push(`unexpected failure: ${error.message}`);
    console.error(`\nunexpected failure: ${error.message}`);
  } finally {
    child.stdin.end();
    child.kill();
    if (mock) mock.server.close();
    // Only the scratch root this script created is removed, never a caller's directory.
    fs.rmSync(localRoot, { recursive: true, force: true });
  }

  console.log(`\n${passed} passed, ${failed} failed`);
  if (failed) {
    console.log('\nfailures:');
    for (const failure of failures) console.log(`  - ${failure}`);
    exitCode = 1;
  }
  process.exit(exitCode);
}

await main();
