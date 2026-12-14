[English](tools.md)

# 工具参考

项目提供十个工具，名称均以 `calagopus_*` 开头。每个工具都会同时返回可读文本和内容相同的结构化数据。下文列出的是结构化数据中的字段。

`server` 接受完整的 UUID、八位短 ID 或完整的服务器名称，名称不区分大小写。设置了 `CALAGOPUS_DEFAULT_SERVER` 时可以省略该参数。可用 `calagopus_list_servers` 查看有哪些服务器。

| 工具 | 用途 |
| --- | --- |
| [`calagopus_panel_info`](#calagopus_panel_info) | 验证 URL 和 API 密钥，显示账户、密钥可见的服务器数量以及允许访问的本地目录。遇到问题时先调用此工具。 |
| [`calagopus_list_servers`](#calagopus_list_servers) | 列出可访问的服务器及其名称、UUID、短 ID、节点、网络分配和资源限额。 |
| [`calagopus_server_status`](#calagopus_server_status) | 查看启停状态、实时资源用量、运行时长、资源限额，以及密钥允许执行的操作。 |
| [`calagopus_server_power`](#calagopus_server_power) | 执行 `start`、`stop`、`restart` 或 `kill`，并等待服务器进入预期状态。 |
| [`calagopus_server_command`](#calagopus_server_command) | 发送一条控制台命令，可选择回读控制台输出。 |
| [`calagopus_server_logs`](#calagopus_server_logs) | 读取最新的控制台日志。 |
| [`calagopus_server_snapshot_logs`](#calagopus_server_snapshot_logs) | 将最新的控制台日志写入本地文件，便于用 `rg` 检索。 |
| [`calagopus_server_files_tree`](#calagopus_server_files_tree) | 查看远程目录树及文件大小。 |
| [`calagopus_server_download`](#calagopus_server_download) | 将文件或目录下载到本地磁盘。 |
| [`calagopus_server_upload`](#calagopus_server_upload) | 将本地文件或目录上传到服务器。 |

## `calagopus_panel_info`

检查已配置的面板，并报告密钥可以访问的范围。无需参数。

返回 `panel_url`、`api_key_hint`、`account`、`server_count`、`allowed_dirs`、`allow_all_dir`、`cwd`、`read_only` 和 `default_server`。

`allowed_dirs` 是去重后的绝对目录路径字符串数组。当 `allow_all_dir` 为 `true` 时，目录访问不受白名单限制，`allowed_dirs` 返回空数组 `[]`。

## `calagopus_list_servers`

默认列出自有和共享服务器。`panel_info` 的 `server_count` 和名称查找使用默认列表。查询管理员列表后，请用返回的 UUID 指定目标服务器，避免同名误选。

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `other` | `false` | 设为 `true` 单独查询管理员可见的其他服务器，需要管理员级 `servers.read` 权限。搜索和分页仅针对本次查询的列表。 |
| `search` | — | 按服务器名称、UUID、短 ID 和所有者匹配。 |
| `page` | `1` | 页码，从 1 开始。 |
| `per_page` | `50` | 每页的服务器数量，最多 100 台。 |

返回 `servers`、`total`、`page` 和 `per_page`。

## `calagopus_server_status`

显示单台服务器的启停状态和实时资源用量。要确认服务器是否正在运行，优先使用此工具。

| 参数 | 含义 |
| --- | --- |
| `server` | 要查询的服务器。 |

返回 `server`、`resources`（CPU、内存、磁盘、网络、运行时长）、`state`、`permissions` 和 `missing_capabilities`。`missing_capabilities` 会列出此密钥无法执行的操作，以及每项操作所需的权限。

## `calagopus_server_power`

发送启停操作并等待服务器进入预期状态。

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `action` | — | `start`、`stop`、`restart` 或 `kill`。 |
| `wait_seconds` | `180` | 等待秒数，最多 300 秒。设为 `0` 时，面板接受请求后立即返回。 |

返回 `server`、`action`、`state_before`、`state_after`、`settled`、`waited_ms` 和 `note`。`settled: false` 表示在等待期内未观察到预期状态，请求已被面板接受。只有观察到服务器经历了一次重启，`restart` 才会报告操作完成。

工具只在服务器处于 `running` 时发送 `stop` 或 `restart`。Calagopus 在任何状态下都接受这两项操作，但某些服务端软件若在启动过程中收到停止命令，可能一直卡在 `stopping`。因此，工具会在其他状态下拒绝这两项操作，并在错误中说明原因。`start` 和 `kill` 不受此状态限制，可用 `kill` 强制终止卡住的服务器。详见[运行行为](usage.zh.md#运行行为)。

## `calagopus_server_command`

向容器已启动的服务器发送一条控制台命令。服务器状态须为 `starting` 或 `running`。

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `command` | — | 一行控制台命令，长度为 1 至 1024 个字符，末尾不带换行符。 |
| `read_back_lines` | `0` | 发送命令后回读的控制台输出行数，最多 1000 行。设置此参数即可看到命令的输出。 |
| `read_back_delay_ms` | `700` | 回读控制台前等待的毫秒数。 |

返回 `server` 和 `command`。请求回读时还会返回 `console_tail`。服务器处于 `offline` 时，面板会返回没有详细说明的 HTTP 500，本工具会在错误中补充可能的原因。

## `calagopus_server_logs`

读取最新的控制台日志。服务器运行时或停止后均可使用。

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `lines` | `100` | 从末尾读取的行数，范围为 1 至 1000。 |
| `strip_ansi` | `true` | 是否移除终端转义序列（颜色、光标控制）。设为 `false` 时返回服务器实际写入的原始控制台内容。 |
| `max_chars` | `20000` | 返回文本的字符上限。日志超出上限时保留最新的字符。设为 `0` 可禁用截断。 |

返回 `server`、`lines_requested`、`lines_returned`、`truncated` 和 `content`。

## `calagopus_server_snapshot_logs`

将最新的控制台日志写入允许的本地目录中的一个 UTF-8 文件，并返回该文件的绝对路径，以便用 `rg`、`grep` 或编辑器检索，而不必把整段日志放进上下文窗口。服务器运行时或停止后均可使用，需要 `control.read-console` 权限。

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `lines` | `1000` | 从末尾截取的行数，范围为 1 至 1000。 |
| `strip_ansi` | `true` | 是否移除终端转义序列（颜色、光标控制）。设为 `false` 时保存服务器实际写入的原始控制台内容。 |
| `save_dir` | `logs` | 保存快照的本地目录。建议传入绝对路径；如果传入相对路径，则以进程工作目录（`cwd`）为基准解析。解析后的目录必须位于允许操作的本地目录内。 |

返回 `file_path`（绝对路径）、`requested_lines`、`written_lines`、`short_of_request`、`captured_at`、`bytes`、`overwritten` 和 `server`。`captured_at` 为带本地 UTC 偏移的 RFC 3339 时间，例如 `2026-12-13T00:46:34.123+08:00`。

文件命名为 `{服务器名}-yyyy-mm-dd hh-mm-ss-sss.log`，同名文件会被直接覆盖。工具始终保留完整行和堆栈跟踪；终端转义序列默认被移除，传入 `strip_ansi: false` 可保存服务器实际写入的控制台内容，包括颜色和光标控制字符。`short_of_request: true` 表示面板的控制台缓冲区不足请求行数，实际行数以 `written_lines` 为准。

与上传和下载相同，解析后的目标路径必须位于允许操作的本地目录内（由 `CALAGOPUS_ALLOW_DIR` 控制，为空时默认 `cwd`，也可通过 `CALAGOPUS_AUTO_ALLOW_CWD=true` 或 `CALAGOPUS_ALLOW_ALL_DIR=true` 放宽）。

## `calagopus_server_files_tree`

以树形结构列出远程目录及文件大小。

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `path` | `/` | 起始目录。 |
| `depth` | `3` | 从 `path` 向下展开的层数，范围为 1 至 10。 |
| `max_entries` | `2000` | 整棵目录树最多列出的条目数。 |
| `include_files` | `true` | 设为 `false` 时只列出目录。 |

返回 `root`、`summary`、`entry_count`、`truncated`、`notes` 和 `tree`。

## `calagopus_server_download`

将文件或目录下载到本地磁盘，保留目录结构。

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `remote_path` | — | 远程文件或目录，例如 `/plugins/config.yml` 或 `/world`。 |
| `local_path` | `.`（`cwd`） | 保存位置。建议传入绝对路径；如果传入相对路径，则以进程工作目录（`cwd`）为基准解析，且解析结果必须位于允许操作的本地目录内。下载单个文件时，如果目标已经是目录、以路径分隔符结尾，或者尚不存在且无扩展名，就将其视为目标目录，并保留远程文件名。 |
| `overwrite` | `false` | 是否替换已有的本地文件。 |
| `dry_run` | `false` | 只报告计划传输的内容。 |
| `max_files` | `5000` | 单次调用可传输的文件数上限。 |

返回 `dry_run`、`summary`、`files_done`、`files_skipped`、`files_failed`、`bytes`、`outcomes` 和 `notes`。`outcomes` 为每个文件记录状态和错误信息。

## `calagopus_server_upload`

将本地文件或目录上传到服务器，按需创建缺失的远程目录。

| 参数 | 默认值 | 含义 |
| --- | --- | --- |
| `local_path` | — | 要上传的本地文件或目录。建议传入绝对路径；如果传入相对路径，则以进程工作目录（`cwd`）为基准解析，且解析结果必须位于允许操作的本地目录内。 |
| `remote_path` | `/` | 远程目标目录。上传目录时，会在目标目录下保留该目录的名称和内部结构。 |
| `overwrite` | `false` | 是否替换已有的远程文件。 |
| `dry_run` | `false` | 只报告计划传输的内容。 |
| `max_files` | `5000` | 单次调用可传输的文件数上限。 |

返回字段与 `calagopus_server_download` 相同。
