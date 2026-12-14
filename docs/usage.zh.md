[English](usage.md)

# 使用 calagopus-manage-mcp

本指南介绍如何在 MCP 客户端中安装、配置和验证此服务，以及使用时可以预期的行为。有关内部实现，请参阅[项目原理](introduction.zh.md)。有关可用工具，请参阅[工具参考](tools.zh.md)。

## 1. 获取可执行文件

`calagopus-manage-mcp` 是一个独立的可执行文件，无需 Node.js、Python 或额外的 DLL。将它复制到固定位置，例如 `C:\Tools\calagopus-manage-mcp\calagopus-manage-mcp.exe`，然后在 MCP 客户端中填写它的绝对路径。

如需自行构建，请参阅[从源码构建](introduction.zh.md#从源码构建)。

## 2. 创建 API 密钥

在面板中打开 **Account → API Keys → Create**。只授予智能体需要的权限，并立即复制密钥，因为面板只显示一次。

| 操作 | 权限 | 使用该权限的工具 |
| --- | --- | --- |
| 查看服务器列表 | `servers.read`（用户权限） | `calagopus_list_servers` |
| 启动 | `control.start` | `calagopus_server_power` |
| 停止或强制终止 | `control.stop` | `calagopus_server_power` |
| 重启 | `control.restart` | `calagopus_server_power` |
| 发送控制台命令 | `control.console` | `calagopus_server_command` |
| 读取控制台输出或日志 | `control.read-console` | `calagopus_server_logs`、`calagopus_server_snapshot_logs`、命令输出回读 |
| 浏览文件 | `files.read` | `calagopus_server_files_tree`、文件传输 |
| 读取文件内容 | `files.read-content` | `calagopus_server_download` |
| 创建文件、上传或创建目录 | `files.create` | `calagopus_server_upload` |

密钥共 48 个字符，由前缀 `c7sp_` 和随后的 43 个字符组成。

## 3. 配置 MCP 客户端

将以下 **DeepSeek Harness** 配置写入 `~/.dsh/profiles/<profile>/cordis.patch.yml`。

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
          # 从环境中读取密钥，避免将密钥写入配置文件。
          CALAGOPUS_API_KEY: !!js process.env.CALAGOPUS_API_KEY
        # 默认为 60 秒。提高超时上限，避免耗时的上传和下载被中断。
        toolCallTimeoutMs: 600000
        failOnStartupError: true
```

添加后，客户端会显示 `mcp__calagopus__calagopus_server_status` 等工具。

**使用 `mcpServers` JSON 结构的客户端**（Claude Code、Cursor、Cline 等）可使用以下配置。

```json
{
  "mcpServers": {
    "calagopus": {
      "command": "C:\\Tools\\calagopus-manage-mcp\\calagopus-manage-mcp.exe",
      "args": [],
      "env": {
        "CALAGOPUS_URL": "https://panel.example.com",
        "CALAGOPUS_API_KEY": "c7sp_..."
      }
    }
  }
}
```

[examples/](../examples) 中有这两份配置，可以直接复制。

## 配置项

| 变量 | 默认值 | 含义 |
| --- | --- | --- |
| `CALAGOPUS_URL` | **必填** | 面板的基础 URL。程序会规范化带 `https://` 的 URL、单独的主机名，以及末尾带 `/` 或 `/api` 的地址。 |
| `CALAGOPUS_API_KEY` | **必填** | 从 Account → API Keys 获取的密钥。 |
| `CALAGOPUS_ALLOW_DIR` | 为空时默认为进程工作目录 | 可选。允许操作的本地目录列表，使用 `;` 分隔多个路径（例如 `D:\Minecraft;Z:\VibeProjects`），开头的 `~` 会展开为用户主目录（例如 `~/Minecraft`）。仅用于安全白名单控制，不影响相对路径的解析基准。 |
| `CALAGOPUS_AUTO_ALLOW_CWD` | `false` | 设为 `true` 时，无论 `CALAGOPUS_ALLOW_DIR` 是否为空，都会将进程工作目录（`cwd`）视为允许目录。 |
| `CALAGOPUS_ALLOW_ALL_DIR` | `false` | 设为 `true` 时，允许操作任何本地目录（关闭本地目录白名单）。仅在你完全信任智能体访问此机器时使用。 |
| `CALAGOPUS_DEFAULT_SERVER` | — | 工具调用省略 `server` 参数时使用的服务器。 |
| `CALAGOPUS_READ_ONLY` | `false` | 隐藏 `calagopus_server_power`、`calagopus_server_command` 和 `calagopus_server_upload`，阻止智能体通过这些工具更改服务器。 |
| `CALAGOPUS_SKIP_STARTUP_CHECK` | `false` | 面板无法访问或密钥被拒绝时也允许启动。默认会在启动时验证面板，验证失败时会报错退出。 |
| `CALAGOPUS_TIMEOUT_MS` | `30000` | 普通 API 调用的单次请求超时。 |
| `CALAGOPUS_CONNECT_TIMEOUT_MS` | `15000` | 连接超时，也用作传输停滞时的无活动时限。 |
| `CALAGOPUS_INSECURE_TLS` | `false` | 接受自签名证书及其他无效证书。 |
| `CALAGOPUS_INLINE_DOWNLOAD_LIMIT_BYTES` | `33554432` | 不超过此大小的文件通过 `files/contents` 单次请求下载，较大的文件使用节点签发的下载 URL。 |
| `CALAGOPUS_UPLOAD_CHUNK_BYTES` | `8388608` | 可续传上传的分块大小，范围为 64 KiB 至 95 MiB。 |
| `CALAGOPUS_MAX_TRANSFER_FILES` | `5000` | 单次传输默认允许的最大文件数。 |
| `CALAGOPUS_LOG` | `warn` | 写入 **stderr** 的日志级别。stdout 用于传输协议消息。 |

### 本地路径如何确定

本地路径处理将两件事彻底解耦：

- **`CALAGOPUS_ALLOW_DIR`（配合 `CALAGOPUS_AUTO_ALLOW_CWD` 与 `CALAGOPUS_ALLOW_ALL_DIR`）** 只回答“哪些目录允许访问”（安全白名单）。
- **进程工作目录（`cwd`）** 只回答“传入相对路径时从哪解析”（路径基准）。

**所有涉及本地路径的工具调用都建议传入绝对路径。** 如果传入相对路径（或下载省略 `local_path` 默认 `.`，快照省略 `save_dir` 默认 `logs`），始终以进程工作目录（`cwd`）为基准解析，不会以 `CALAGOPUS_ALLOW_DIR` 的第一项为基准。

- 如果 `CALAGOPUS_ALLOW_DIR` 只包含分号和可选的空白字符（如 ` ; ; `），服务器将拒绝启动。请至少填写一个目录，或留空以使用工作目录。
- **`CALAGOPUS_ALLOW_DIR` 未设置或为空时**，会自动将进程工作目录（`cwd`）视为允许目录。如果希望操作随项目切换，且客户端会在项目目录中启动 MCP 服务器，保持留空即可。
- **设置了 `CALAGOPUS_ALLOW_DIR` 时**，默认仅允许访问列表中的目录；如果同时希望允许访问进程工作目录，设置 `CALAGOPUS_AUTO_ALLOW_CWD=true` 即可。
- **设置 `CALAGOPUS_ALLOW_ALL_DIR=true` 时**，允许操作任何本地目录。

`calagopus_server_download`、`calagopus_server_upload` 和 `calagopus_server_snapshot_logs` 均遵循这套统一规则。调用 `calagopus_panel_info` 并查看 `allowed_dirs`、`allow_all_dir` 和 `cwd`，即可确认当前生效的允许目录和工作目录。

MCP 规范在定义 stdio 传输时只规定客户端将 MCP 服务器作为子进程启动。工作目录、环境变量和客户端保留的实例数量均由客户端决定。因此，默认根目录取决于客户端从哪个目录启动进程。

| 客户端 | 启动 MCP 服务器时使用的工作目录 |
| --- | --- |
| OpenCode | 使用工作区目录，每个工作区启动一个服务器进程。 |
| Claude Code | CLI 使用项目目录，桌面应用使用 `$HOME`。Windows 上曾观察到 `C:\WINDOWS\system32`，通过 `uvx` 启动时也曾观察到 `uvx` 缓存目录。Claude Code 的文档建议服务器使用 `CLAUDE_PROJECT_DIR` 来避免依赖工作目录。Windows 上会忽略其 `cwd` 配置字段。 |
| Codex CLI | 优先使用 `mcp_servers.<name>.cwd`，未设置时使用调用方的运行目录。它会在启动服务器时**清空环境变量**，请在 `env` 中列出你用到的 `CALAGOPUS_*` 变量。设置 `experimental_environment = "remote"` 时，也可能在另一台机器上运行此服务器。 |
| Gemini CLI | 如果设置了 `mcpServers.<name>.cwd`，则使用该目录。 |

- 从用户主目录启动时，沙箱会覆盖该目录下的所有文件，包括 `~/.ssh`。
- 从预期之外的目录启动时，项目路径可能会因超出沙箱而被拒绝，看起来像是工具出了故障。

## 运行行为

- **启动时会验证面板。** 在接受会话前，MCP 服务器会调用面板的账户接口。如果面板无法访问或密钥被拒绝，进程会以状态码 2 退出并解释原因。如果面板 URL 发生重定向，例如代理将 `http://` 升级为 `https://`，错误中会明确指出。设置 `CALAGOPUS_SKIP_STARTUP_CHECK=true` 可跳过验证。
- **`server` 接受服务器名称。** 完整 UUID、八位短 ID 或完整名称均可用，名称不区分大小写。可用 `calagopus_list_servers` 查看候选服务器。如果名称匹配多台服务器，错误会列出这些候选项。
- **启停操作会等待状态变化。** `wait_seconds` 默认为 180 秒（3 分钟），上限为 300 秒。结果中的 `settled` 表示是否观察到了预期状态。`settled: false` 表示等待结束时操作仍在进行。
- **只有服务器处于 `running` 时才会发送 `stop` 和 `restart`。** Calagopus 本身在任何状态下都接受这两项操作，但不同服务端软件对启动期间收到的停止命令有不同处理方式。Minecraft 会把命令排队，启动完成后再停止。Velocity 会丢弃 `exit` 命令，导致面板一直显示 `stopping`。因此，本工具先读取当前状态，在其他状态下会拒绝 `stop` 和 `restart` 并说明原因。可以等待服务器进入 `running`，或用 `kill` 强制终止卡住的服务器。`start` 和 `kill` 不受此状态限制。
- **日志同时受行数和字符数限制。** 面板最多返回 1000 行。如果日志超出 `max_chars`（默认 20000），只保留最新的字符，以免日志占满上下文窗口。终端颜色转义序列默认会被移除；两个日志工具都支持传入 `strip_ansi: false`，以保留服务器实际写入的控制台内容。
- **快照保存在本地。** `calagopus_server_snapshot_logs` 会把控制台日志写入 `save_dir`（默认 `logs`）中的 `{服务器名}-yyyy-mm-dd hh-mm-ss-sss.log`，并返回绝对路径，供 `rg`、`grep` 或编辑器检索。工具会保留完整行和堆栈跟踪；终端转义序列默认被移除，传入 `strip_ansi: false` 可原样保留。同名文件会被直接覆盖。建议为 `save_dir` 传入绝对路径；如果传入相对路径，则以进程工作目录（`cwd`）为基准解析，且解析结果必须位于允许操作的本地目录内。
- **发送控制台命令要求容器已启动，游戏可以仍在启动。** 面板在服务器处于 `starting` 或 `running` 时接受 `/command` 请求。服务器处于 `offline` 时，面板会返回没有详细说明的 HTTP 500，本工具会在错误中补充可能的原因。
- **传输目录会保留原目录结构**，行为类似 `scp -r`。将 `/plugins` 下载到 `D:\out` 会写入 `D:\out\plugins\…`。以 `remote_path: "/"` 上传 `D:\cfg\plugins` 会写入 `/plugins/…`。
- **下载单个文件时，`local_path` 可以是目录或具体文件路径。** 已存在的目录、以路径分隔符结尾的路径，以及尚不存在且无扩展名的路径（例如 `D:\backups`），都会被视为目标目录并保留远程文件名。其他路径会直接作为目标文件路径使用。
- **默认跳过已存在的文件。** 下载会跳过已有的本地文件，上传会跳过已有的远程文件，并在逐文件报告中标明。传入 `overwrite: true` 可覆盖这些文件。日志快照是唯一例外：文件名带有采集时间，同名文件会被有意覆盖。
- **传输结果可由程序直接读取。** `files_done`、`files_skipped`、`files_failed` 和 `bytes` 是计数值。`outcomes` 为每个文件记录状态和错误信息。
- **`dry_run: true`** 会列出计划传输的内容，且不会更改本地或远程文件。
- **远程路径不能包含 `..` 路径段。** 只要出现 `..`，请求就会被拒绝。
- **`permissions: ["*"]`** 表示面板报告该密钥拥有通配权限，通常是管理员使用的密钥。此类密钥拥有全部权限，因此 `calagopus_server_status` 不会报告缺少的权限。

## 故障排查

| 现象 | 原因及处理方法 |
| --- | --- |
| `CALAGOPUS_API_KEY is not set`（退出码 2） | `env` 配置未传入子进程。DSH 会清除子进程环境中疑似凭据的变量，因此必须在 `config.env` 中显式列出 `CALAGOPUS_*`。其他一些客户端会清空整个环境。 |
| `cannot use the Calagopus panel`（退出码 2） | 启动验证失败。消息会指出具体原因，例如面板不可达、密钥被拒绝或 URL 发生重定向。修正 URL 或密钥，也可设置 `CALAGOPUS_SKIP_STARTUP_CHECK=true` 以允许启动。 |
| HTTP 401，且消息提到重定向 | 请求 `CALAGOPUS_URL` 时发生了重定向，通常是从 `http://` 升级到 `https://`，导致转发过程中丢失了 Authorization 请求头。将 `CALAGOPUS_URL` 设为重定向目标，并写明协议。 |
| HTTP 401 | 密钥有误、已过期或已禁用。面板只显示一次密钥，不确定时可以重新创建。`--check` 会显示密钥的前几个字符，便于核对。 |
| HTTP 403，且消息列出权限名称 | 密钥有效，但缺少该服务器的对应权限。编辑密钥并授予该权限。 |
| HTTP 404 `server not found` | UUID 或名称有误，或者密钥无法访问该服务器。 |
| HTTP 409 `server is unavailable` | 服务器已暂停，或正在安装、迁移。 |
| HTTP 429 | 达到面板的请求频率限制，稍后重试。 |
| `could not reach the Calagopus panel` | URL 有误，或本机无法访问面板。如果通过代理联网，请为面板主机设置 `NO_PROXY`。 |
| 自签名证书错误 | 设置 `CALAGOPUS_INSECURE_TLS=true`，或将面板的 CA 安装到 Windows 证书存储中。 |
| 下载正常，但上传返回 HTTP 413 | 文件超出节点的 `api.upload_limit`，默认为 100 MiB。可提高该限制，或使用 SFTP 传输很大的文件。 |
| 传输大文件时工具调用超时 | 提高 MCP 客户端的单次调用超时。DSH 的配置项是 `toolCallTimeoutMs`，默认 60 秒。 |
| `local path … is outside the allowed area` | 请传入允许目录内的绝对路径，或将目标目录加入 `CALAGOPUS_ALLOW_DIR`；也可以设置 `CALAGOPUS_AUTO_ALLOW_CWD=true` 允许工作目录，或设置 `CALAGOPUS_ALLOW_ALL_DIR=true` 允许所有本地目录。 |
