[简体中文](README.zh.md)

# calagopus-manage-mcp

A local MCP server that lets an AI agent drive a **Calagopus** game server panel: power
control, console commands, live status, log tails and log snapshots, file browsing, and
download/upload between the machine running the agent and the server it manages.

It is a single self-contained binary — no Node, Python or DLLs — and speaks MCP over **stdio**,
so an MCP client launches it as a child process. Everything is configured with two environment
variables: the panel URL and an API key.

```
MCP client ──stdio──> calagopus-manage-mcp ──HTTPS──> Calagopus panel ──> Wings ──> game server
                            │
                            └── local disk (downloads / uploads / log snapshots)
```

## Documentation

| Document | For |
| --- | --- |
| [docs/usage.md](docs/usage.md) | Installing it, configuring your MCP client, and using it. **Start here.** |
| [docs/tools.md](docs/tools.md) | The tools it exposes and what each one does. |
| [docs/introduction.md](docs/introduction.md) | Architecture, design notes, and the panel API it drives — for developers and maintainers. |

Ready-to-copy MCP client configuration lives in [`examples/`](examples).

## License

MIT — see [LICENSE](LICENSE). Calagopus itself is a separate project (MIT) — see
[calagopus.com](https://calagopus.com) and [github.com/calagopus/panel](https://github.com/calagopus/panel).
