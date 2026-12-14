[English](introduction.md)

# calagopus-manage-mcp 的工作原理

本文面向开发者、维护者和希望了解内部实现的读者。安装与配置步骤见[使用指南](usage.zh.md)。

## 项目简介

这是一个本地 MCP 服务器，通过客户端 API 操作一个 **Calagopus** 游戏服务器面板。它可以启停游戏服务器、发送控制台命令、读取日志和管理文件。用户、节点、Egg 和备份等面板管理功能不在其范围内。

```
MCP 客户端 ──stdio──> calagopus-manage-mcp ──HTTPS──> Calagopus 面板 ──> Wings ──> 游戏服务器
                            │
                            └── 本地磁盘（下载／上传）
```

MCP 客户端将其作为子进程启动，通过 **stdio** 的 stdin 和 stdout 与之通信。stdout 用作协议通道，所有诊断信息都写入 **stderr**。默认日志级别为 `warn`，可用 `CALAGOPUS_LOG` 调整。只有在显式使用 `--help`、`--version`、`--check` 或 `--list-tools` 进入命令行模式时，程序才会向 stdout 写入协议消息以外的内容。

## 安全模型

项目有三层独立的防护，按重要性从高到低排列。

1. **API 密钥自身的权限。** 由面板强制执行。即使智能体请求停止服务器，没有 `control.stop` 权限的密钥也无法执行该操作。
2. **`CALAGOPUS_READ_ONLY`。** 从工具目录中移除三个可修改服务器状态的工具，模型也就看不到它们。
3. **本地路径沙箱。** 在解析符号链接和 `..` 之后，上传、下载和日志快照工具只允许访问允许目录列表中的路径（由 `CALAGOPUS_ALLOW_DIR` 指定，为空时默认使用 MCP 进程的工作目录；设置 `CALAGOPUS_AUTO_ALLOW_CWD=true` 可始终包含工作目录，设置 `CALAGOPUS_ALLOW_ALL_DIR=true` 可允许所有本地目录）。安全白名单与相对路径解析完全解耦，相对路径始终以进程工作目录（`cwd`）为基准。被拒绝时，错误信息会说明允许访问哪些目录以及当前工作目录。

前两层保护**远程服务器**。第三层保护**运行智能体的机器**，避免智能体受提示注入影响而把本地机密上传到服务器。上传和下载会实际移动数据，`kill` 也可能导致数据丢失。只为密钥授予你希望智能体拥有的权限。

## 与面板 API 的对应关系

项目对照 Calagopus 面板源码（`backend/src/routes/api/client/servers/…`）核验了每个端点，并在 HTTP/2 反向代理后的实际面板上进行了测试。测试包括完整的停止再启动流程、发送控制台命令并回读输出，以及下载、上传、再次下载并用 SHA-256 验证的往返传输。

| 用途 | 请求 |
| --- | --- |
| 身份验证 | 在 `/api/client/…` 的请求中添加 `Authorization: Bearer <key>` |
| 账户 | `GET /api/client/account` |
| 服务器列表 | `GET /api/client/servers?search=&page=&per_page=&other=false` |
| 单台服务器 | `GET /api/client/servers/{server}` |
| 实时资源用量 | `GET /api/client/servers/{server}/resources` |
| 启停操作 | `POST /api/client/servers/{server}/power` `{action}` |
| 控制台命令 | `POST /api/client/servers/{server}/command` `{command}` |
| 日志 | `GET /api/client/servers/{server}/logs?lines=` |
| 目录列表 | `GET /api/client/servers/{server}/files/list?directory=&page=&per_page=` |
| 文件元数据 | `POST /api/client/servers/{server}/files/stat` `{root, files}` |
| 创建目录 | `POST /api/client/servers/{server}/files/create-directory` `{root, name}` |
| 读取文件 | `GET /api/client/servers/{server}/files/contents?file=` |
| 下载 URL | `GET /api/client/servers/{server}/files/download?root=&files=&directory=` → 带签名的节点 URL |
| 上传 URL | `GET /api/client/servers/{server}/files/upload` → 带签名的节点 URL，随后使用 `HEAD` 和 `PATCH` |

- **`per_page` 上限是 100。** 超出上限会返回 `{"errors":["per_page: greater than 100"]}`。
- **删除文件使用 `POST /files/delete`。** Pterodactyl 在对应操作中使用 `DELETE`。

也可以检出后续版本的源码，重新核对 API 定义。

```bash
git clone --filter=blob:none --no-checkout --depth 1 https://github.com/calagopus/panel.git panel-ref
cd panel-ref
git sparse-checkout set backend/src/routes frontend/src shared/src
git checkout main
```

## 设计说明

**在启动阶段验证面板。** MCP 服务器会在接受会话之前调用 `GET /api/client/account`。面板不可用时，程序以状态码 2 退出，因此无需等到第一次工具调用才发现问题。发生重定向时，错误会指出具体的面板 URL。reqwest 在请求跨源时会移除 `Authorization` 请求头，所以当代理将 `http://` 重定向到 `https://` 时，可能返回一个看起来像密钥错误的 HTTP 401。

**判断重启时同时观察状态和运行时长。** `restart` 从 `running` 开始，最终也回到 `running`。如果只做一次轮询，可能读到的还是旧进程的状态。在实际面板上测试时，旧实现曾在 1.5 秒后返回 `settled: true`，但运行时长没有重置。现在需要观察到状态离开了初始值，或运行时长重置，才会确认服务器确实经历了一次重启。两项信号都来自同一个 `/resources` 响应，无需额外请求。如果两项信号均未出现，工具会返回 `settled: false` 并附上说明。等待总会在截止时间结束，默认 180 秒，最多 300 秒，避免卡住的面板让调用一直挂起。

**控制台文本默认移除 ANSI 转义序列。** 面板的实时控制台保留服务端输出的颜色。`PanelClient::logs` 会在返回前移除 CSI、OSC 和字符集切换序列，这个辅助逻辑由项目直接实现，无需增加依赖。`PanelClient::logs_raw` 执行同样的请求但不做清理。两个日志工具都接受 `strip_ansi` 参数（默认 `true`），按取值选择对应调用：智能体读取文本时得到干净输出，而用于本地分析的快照可以在调用方要求时保留原始字节。

**快照与文件传输共用同一套本地路径沙箱。** `calagopus_server_snapshot_logs` 的 `save_dir` 支持传入绝对路径（推荐），传入相对路径时则以进程工作目录（`cwd`）为基准解析（默认 `logs`）。目录与最终文件路径在折叠 `.`、`..` 并解析符号链接后都必须位于允许操作的本地目录内，同时拒绝通过符号链接写入。路径中唯一来自面板的部分是服务器名，因此在生成文件名前会先将其缩减为单一安全路径片段。

**上传支持续传。** 工具使用节点守护进程的可续传协议。先用 `HEAD` 获取当前偏移量，再通过分块 `PATCH` 上传，携带 `Upload-Offset`、`Upload-Length` 和 `Upload-Complete` 请求头。收到 `409` 后重新同步偏移量，收到 `401` 后刷新令牌。

**安全白名单与相对路径基准彻底解耦。** `CALAGOPUS_ALLOW_DIR`（配合 `CALAGOPUS_AUTO_ALLOW_CWD` 和 `CALAGOPUS_ALLOW_ALL_DIR`）只回答“哪些目录允许访问”，进程工作目录（`cwd`）只回答“传入相对路径时从哪解析”。当 `CALAGOPUS_ALLOW_DIR` 未设置或为空时，会自动将进程 `cwd` 视为允许目录，从而在客户端于项目目录中启动服务器时让传输随项目切换。[使用指南](usage.zh.md#本地路径如何确定)记录了各客户端的行为，以及如何配置 `CALAGOPUS_ALLOW_DIR` 和 `CALAGOPUS_AUTO_ALLOW_CWD`。项目曾考虑通过 `roots/list` 向客户端查询根目录。MCP 项目已在 [SEP-2577](https://modelcontextprotocol.io/seps/2577-deprecate-roots-sampling-and-logging) 中弃用 roots，并建议通过服务器配置传入路径，现有的 `CALAGOPUS_ALLOW_DIR` 已支持这种做法。roots 仅提供参考信息，无法作为访问控制机制，在 2026-07-28 版协议的连接中也已移除。

## 仓库结构

```text
calagopus-manage-mcp/
├── src/
│   ├── main.rs        stdio 入口、命令行模式、写入 stderr 的日志
│   ├── lib.rs         组织模块，以便集成测试调用真实工具
│   ├── config.rs      解析环境变量、展开 ~、规范化 URL
│   ├── error.rs       提供处理线索的错误类型
│   ├── panel/         /api/client 的 HTTP 客户端，包括传输和账户、服务器、文件、上传接口
│   ├── model/         面板及 Wings 响应的数据类型，如服务器、文件、资源用量
│   ├── transfer/      下载、可续传上传和传输报告
│   ├── tools/         十个 MCP 工具及其输出格式
│   ├── tree.rs        递归列出目录并渲染 ASCII 目录树
│   ├── localfs.rs     本地路径沙箱
│   ├── snapshot.rs    日志快照的路径、命名和 UTF-8 写入
│   └── remotepath.rs  远程 POSIX 路径处理
├── tests/
│   ├── common/        各测试文件共用的模拟面板、节点守护进程和测试环境
│   ├── panel.rs  servers.rs  power.rs  commands_logs.rs  snapshot_logs.rs
│   ├── file_tree.rs  download.rs  upload.rs  registration.rs
│   └── protocol.rs    通过进程内双工通道测试 MCP 接口
├── scripts/
│   ├── smoke-test.py     通过实际的 MCP stdio 测试构建产物
│   └── crates-mirror.mjs 可选的离线构建替代方案
├── skills/SKILL.md       供调用工具的智能体使用的操作指南
├── docs/                项目文档
└── examples/            可直接复制的 MCP 客户端配置
```

## 从源码构建

需要 Rust 工具链 1.88 或更高版本。Windows 上还需要 MSVC 构建工具。

```powershell
cargo build --release      # target/release/calagopus-manage-mcp.exe
cargo test                 # 单元测试和模拟面板集成测试
cargo clippy --all-targets
cargo fmt --all
python scripts/smoke-test.py
```

- **检出路径应只包含 ASCII 字符。** 如果输出路径包含非 ASCII 字符，MSVC 的 `cl.exe` 会报 `D8050 … c1.dll`，导致需要编译 C 代码的依赖构建失败。
- **TLS 有意选用 `native-tls`（Windows 上使用 SChannel）。** 这样可以避免上述 C 编译依赖，并使用 Windows 证书存储。企业安装的 CA 和已经信任的自签名面板 CA 无需额外配置即可使用。
- **reqwest 必须启用 `http2` 功能。** 面板通常部署在 nginx、Caddy 或 Cloudflare 等代理之后，这些代理通过 ALPN 协商 `h2`。如果没有启用该功能，代理一旦选用 `h2`，hyper-util 就会因 `http2 feature is not enabled` 而 panic。
- **`scripts/crates-mirror.mjs`** 是一个可选的本地 crates.io HTTP 镜像，仅在 SChannel 不可用的环境中需要。例如，受限令牌可能使 Cargo 返回 `schannel: AcquireCredentialsHandle failed`。Windows 上的 Cargo 使用 curl 和 SChannel，即使其他程序能访问 crates.io，Cargo 也可能无法连接。运行该脚本并将 `.cargo/config.toml` 指向 `sparse+http://127.0.0.1:8799/index/`。

## 测试

- `cargo test` 运行单元测试及 `tests/` 下的集成测试。`tests/common/` 使用 `axum` 启动模拟面板和节点守护进程，并让实际的工具实现访问它们。工具目录、文件传输、启停状态变化、错误映射和本地沙箱都通过实际的 HTTP 接口形式接受测试。各主题的测试文件直接调用工具，`tests/protocol.rs` 还通过 `tokio::io::duplex` 通道使用 rmcp 客户端调用真实的 MCP 接口，覆盖工具注册、JSON Schema 生成、`tools/call` 分发和工具级错误。
- `scripts/smoke-test.py` 使用 Python 标准库，通过 MCP stdio 测试构建出的可执行文件。默认使用模拟面板，传入 `--panel-url` 和 `--api-key` 可以对实际面板运行只读检查。发布 CI 使用 Python 3.15.2。

## 许可证

本项目采用 MIT 许可证，详见 [LICENSE](../LICENSE)。Calagopus 是一个独立项目，也采用 MIT 许可证。详见 [calagopus.com](https://calagopus.com) 和 [Calagopus 面板源码](https://github.com/calagopus/panel)。
