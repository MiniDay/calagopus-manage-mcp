---
name: calagopus-panel
description: 当用户希望通过 mcp__calagopus__* 工具操作 Calagopus 游戏服务器面板时使用。可启动、停止或重启服务器，发送控制台命令，检查服务器是否运行，查看日志，浏览文件，或在本机与服务器之间传输文件。相关工具调用失败、需要向用户解释原因时，也使用本指南。
---

[English](SKILL.md)

# 操作 Calagopus 服务器

十个 `mcp__calagopus__*` 工具通过客户端 API 操作**一个 Calagopus 面板**。它们支持服务器启停、控制台、日志和文件操作。用户、节点、Egg 和备份等管理操作请引导用户在面板界面中完成。

## 从哪里开始

- **遇到身份验证或权限错误，或不清楚密钥可以访问什么**时，调用 `mcp__calagopus__calagopus_panel_info`。此工具会验证 URL 和密钥，并报告账户、可见的服务器数量、允许操作的本地目录和进程工作目录。
- **需要确定服务器名称**时，调用 `mcp__calagopus__calagopus_list_servers`。其余针对单台服务器的工具均接受 `server` 参数。
- **其他情况**直接使用请求所需的工具。

## 指定服务器

`server` 接受完整的 UUID、八位短 ID 或**完整的服务器名称**，名称不区分大小写。用户通常会提供名称，可以直接传入该名称。回复中可用短 ID 简洁地标识服务器。如果名称匹配多台服务器，错误消息会列出候选项，请依据该列表选择。如果已设置 `CALAGOPUS_DEFAULT_SERVER`，可以省略 `server`。

默认查询自有和共享服务器。需要通过管理员权限查找其他服务器时，再调用一次 `calagopus_list_servers` 并传入 `other: true`。后续操作使用返回的完整 UUID，因为名称查找只搜索默认列表。

## 常见操作

### 查看服务器是否运行及其当前状态

调用 `mcp__calagopus__calagopus_server_status`，查看 `state` 和资源限额信息。该查询比读取日志更轻量，首次查看和后续确认状态时都可优先使用。回复中说明服务器的启停状态，以及是否已暂停、正在安装或正在迁移。

### 重启、停止或启动服务器

调用 `mcp__calagopus__calagopus_server_power` 并传入 `action`。调用会等待状态变化，默认等待 3 分钟，最多 5 分钟，并返回实际观察到的情况。若返回 `settled: true` 和 `state_after: running`，说明服务器已恢复运行，可以结束轮询。若返回 `settled: false`，说明请求已被接受，但等待结束时状态仍在变化。向用户说明情况，并提出可再次检查。

只有观察到服务器离开初始状态或运行时长重置后，工具才会确认重启完成。如果备注说明这两项都未观察到，面板已经停止更新状态。向用户说明这一点。

服务器处于 `running` 时才能使用 `stop` 和 `restart`。工具会拒绝其他状态下的这两项操作，因为启动期间发送停止命令可能让某些服务端软件一直卡在 `stopping`。卡在 `starting` 或 `stopping` 的服务器可用 `kill` 强制终止。

### 排查崩溃或查看输出

调用 `mcp__calagopus__calagopus_server_logs` 并传入 `lines`。从日志**末尾**开始查看，最后几行通常就能找到线索，例如堆栈跟踪、`OutOfMemoryError` 或插件缺失。引用相关的 3 至 10 行即可。只有 `truncated` 标记显示输出被截断时，才提高 `max_chars`。颜色控制字符默认会被移除；只有确实需要查看终端转义序列本身时，才设置 `strip_ansi: false`。

### 日志太长，或需要多次检索

改用快照，不必把整段日志放进对话。调用 `mcp__calagopus__calagopus_server_snapshot_logs` 并传入 `lines`，工具会把日志写入 `<save_dir>/<服务器名>-<时间戳>.log`（建议传入绝对路径 `save_dir`；相对路径及默认 `logs` 以进程工作目录为基准解析），并返回绝对路径 `file_path`。随后用本地工具检索该文件，例如 `rg -n "exception|OutOfMemory" "<file_path>"`，只引用找到的内容。`short_of_request: true` 表示面板缓冲区不足请求行数：采集是完整的，只是更短。终端颜色控制字符默认会被移除；只有转义序列本身是证据时，才传入 `strip_ansi: false`。

### 发送命令并查看输出

调用 `mcp__calagopus__calagopus_server_command` 并设置 `read_back_lines`，例如 20。这个参数用于回读命令输出，省略时只能得知命令已被接受。容器必须已启动。面板在服务器处于 `starting` 或 `running` 时接受控制台命令，处于 `offline` 时会拒绝命令。遇到这种情况，先用 `calagopus_server_status` 检查状态，启动服务器后再发送命令。

### 查看文件

调用 `mcp__calagopus__calagopus_server_files_tree` 并传入 `path` 和 `depth`。先用较小的深度（2 至 3 层）了解目录结构，再对所需目录深入查询。如果返回 `truncated: true` 或提示部分目录未展开，只对相关子目录提高 `depth`。

### 传输文件

上传和下载都会保留目录结构，行为类似 `scp -r`。

1. 先调用 `mcp__calagopus__calagopus_server_download` 或 `mcp__calagopus__calagopus_server_upload`，并设置 **`dry_run: true`**。涉及两个以上的文件时，向用户展示返回的文件清单。
2. 去掉 `dry_run`，用其余相同的参数再次调用。

上传和下载默认都会跳过已有文件，逐文件报告中会注明。只有用户明确要求替换时才传入 `overwrite: true`。建议对 `local_path` 传入绝对路径（相对路径以进程工作目录为基准解析）。本地路径必须位于 `calagopus_panel_info` 报告的允许目录内。访问被拒绝时，错误会列出允许的目录。需要访问其他目录时，请让用户调整 `CALAGOPUS_ALLOW_DIR`（或开启 `CALAGOPUS_AUTO_ALLOW_CWD` / `CALAGOPUS_ALLOW_ALL_DIR`），并保持文件在其原位置。

## 解读结果

每个工具都会同时返回可读文本和内容相同的结构化数据。

| 字段 | 含义 |
| --- | --- |
| `settled: false`（启停操作） | 请求已被接受，但等待结束时尚未观察到预期状态。若备注说明面板既未报告状态变化，也未报告运行时长重置，请告知用户面板已停止更新状态。 |
| `missing_capabilities`（状态） | 密钥无法执行的操作，每项都列出所需的权限。 |
| `truncated: true`（日志、目录树） | 已触及限制。文本受 `max_chars` 限制，目录树受 `depth` 或 `max_entries` 限制。 |
| `short_of_request: true`（快照） | 面板控制台缓冲区不足请求行数。`written_lines` 是实际保存的行数，并非失败。 |
| `notes`（传输、目录树） | 记录无法列出的目录、因是符号链接而被跳过的文件，以及已触及的限制。 |
| 传输报告中的 `[FAIL]` 行 | 显示失败的文件及原因。其他文件仍可继续传输。 |

## 工具调用失败时

错误消息会指出可处理的原因。根据消息向用户解释，并按原因处理。

| 消息中出现的内容 | 向用户说明 |
| --- | --- |
| `CALAGOPUS_API_KEY` 或 HTTP 401 | 密钥有误、已过期或已禁用。密钥只在创建时显示一次，可能需要在 Account → API Keys 中重新创建。 |
| HTTP 403，且带有权限名称 | 密钥有效，但缺少该服务器的相应权限。请编辑密钥并授予该权限，并指明权限名称。 |
| HTTP 404 `server not found` | 名称或 ID 有误，或者密钥无法访问该服务器。列出服务器后再确认。 |
| HTTP 409 `server is unavailable` | 服务器已暂停，或正在安装、迁移。需等到服务器恢复可用后才能执行操作。 |
| HTTP 429 | 达到请求频率限制，稍后重试。 |
| `could not reach the Calagopus panel` | 面板 URL 有误，或本机无法访问面板。 |
| `outside the allowed area` | 路径超出本地允许目录范围，请传入允许目录内的绝对路径，或由用户调整 `CALAGOPUS_ALLOW_DIR`（或设置 `CALAGOPUS_AUTO_ALLOW_CWD=true` / `CALAGOPUS_ALLOW_ALL_DIR=true`）。 |
| ``no `server` was given`` | 未配置默认服务器，请传入 `server`。 |
| 发送控制台命令时出现服务端错误 | 容器可能已停止（`offline`）。先检查状态并启动服务器，再重新发送命令。 |

## 操作约束

- **以密钥权限为准。** 缺少 `control.stop` 的密钥无法停止服务器，面板会拒绝请求。向用户说明缺少的权限。
- **`CALAGOPUS_READ_ONLY` 可能已开启。** 开启时，工具目录中不会显示启停、控制台命令和上传工具。只读工具仍可使用。
- **启停操作和上传会更改用户的服务器。** 按用户的请求执行启停操作或发送控制台命令。需要恢复运行时优先使用 `restart`。`kill` 可能丢失未保存的数据，涉及此操作时应向用户说明。
- **传输会访问用户的磁盘。** 在沙箱内操作。较大的传输优先使用 `dry_run`，仅在用户要求覆盖时开启 `overwrite`。
- **快照同样会写入文件。** 建议传入允许目录内的绝对路径作为 `save_dir`（相对路径以进程 `cwd` 为基准解析），超出允许目录的路径会被拒绝。同名快照被覆盖是预期行为。
- **回复中不得粘贴 API 密钥。** 使用“已配置的密钥”指代。
