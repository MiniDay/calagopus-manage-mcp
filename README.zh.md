[English](README.md)

# calagopus-manage-mcp

这是一个本地 MCP 服务器，让 AI 智能体通过 **Calagopus** 面板管理游戏服务器，包括启停服务器、发送控制台命令、查看实时状态和最新日志、把日志截取到本地文件、浏览文件，以及在运行智能体的电脑与所管理的服务器之间上传和下载文件。

项目以独立的可执行文件发布，无需 Node.js、Python 或额外的 DLL。它通过 **stdio** 与 MCP 客户端通信，由客户端将其作为子进程启动。配置面板 URL 和 API 密钥这两个环境变量后即可使用。

```
MCP 客户端 ──stdio──> calagopus-manage-mcp ──HTTPS──> Calagopus 面板 ──> Wings ──> 游戏服务器
                            │
                            └── 本地磁盘（下载／上传／日志快照）
```

## 文档

| 文档 | 内容 |
| --- | --- |
| [使用指南](docs/usage.zh.md) | 安装、配置 MCP 客户端及使用工具。**从这里开始。** |
| [工具参考](docs/tools.zh.md) | 所有工具及其用途。 |
| [项目原理](docs/introduction.zh.md) | 架构、设计说明和面板 API，供开发者和维护者参考。 |

可直接复制的 MCP 客户端配置位于 [examples/](examples)。

## 许可证

本项目采用 MIT 许可证，详见 [LICENSE](LICENSE)。Calagopus 是一个独立项目，也采用 MIT 许可证。详见 [calagopus.com](https://calagopus.com) 和 [Calagopus 面板源码](https://github.com/calagopus/panel)。
