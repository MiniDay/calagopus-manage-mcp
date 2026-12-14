//! `calagopus-manage-mcp` — a local MCP server for Calagopus game server panels.
//!
//! Runs over stdio, so an MCP client launches it as a child process. Because stdout is the
//! protocol channel, every diagnostic goes to stderr; a stray `println!` would corrupt the
//! session, so this binary never writes to stdout except for explicit CLI modes
//! (`--help`, `--version`, `--check`, `--list-tools`).

//! Thin stdio entry point.
//!
//! All behaviour lives in the library crate; this file only parses the few CLI flags,
//! builds the server, and hands it the stdio transport. Keeping it thin is what lets the
//! integration tests drive the real tool implementations in-process.

use std::process::ExitCode;

use rmcp::{ServiceExt, transport::stdio};
use tracing_subscriber::EnvFilter;

use calagopus_manage_mcp::config::Config;
use calagopus_manage_mcp::localfs::LocalSandbox;
use calagopus_manage_mcp::panel::PanelClient;
use calagopus_manage_mcp::tools::CalagopusServer;
const HELP: &str = "\
calagopus-manage-mcp — MCP server for Calagopus game server panels (stdio transport)

USAGE:
    calagopus-manage-mcp                Run as an MCP server on stdio (what an MCP client does)
    calagopus-manage-mcp --check        Verify the panel URL and API key, then exit
    calagopus-manage-mcp --list-tools   Print the tool names this build exposes, then exit
    calagopus-manage-mcp --help         Show this help
    calagopus-manage-mcp --version      Show the version

REQUIRED ENVIRONMENT:
    CALAGOPUS_URL             Base URL of your panel, e.g. https://panel.example.com
                              (include the scheme; an http:// URL that redirects to https
                              is rejected, because credentials are not resent across it)
    CALAGOPUS_API_KEY         API key from Account -> API Keys

OPTIONAL ENVIRONMENT:
    CALAGOPUS_DEFAULT_SERVER       Server used when a tool omits `server`
    CALAGOPUS_ALLOW_DIR            Allowed local directories, separated by `;` (default: the
                                   process working directory when unset or empty). A leading
                                   `~` is expanded. Only controls the security allowlist;
                                   relative paths always resolve against the process cwd.
    CALAGOPUS_AUTO_ALLOW_CWD       Set to true to always include the process working directory
                                   in the allowed directories, even when CALAGOPUS_ALLOW_DIR
                                   is set
    CALAGOPUS_ALLOW_ALL_DIR        Set to true to allow operating on any local directory
    CALAGOPUS_READ_ONLY            Set to true to expose only the read-only tools
    CALAGOPUS_SKIP_STARTUP_CHECK   Set to true to start even when the panel is unreachable
    CALAGOPUS_TIMEOUT_MS           Per-request timeout (default 30000)
    CALAGOPUS_CONNECT_TIMEOUT_MS   Connect timeout (default 15000)
    CALAGOPUS_INSECURE_TLS         Set to true to accept self-signed certificates
    CALAGOPUS_INLINE_DOWNLOAD_LIMIT_BYTES
                                   Files up to this size use the single-request download
                                   path (default 33554432)
    CALAGOPUS_UPLOAD_CHUNK_BYTES   Resumable upload chunk size (default 8388608)
    CALAGOPUS_MAX_TRANSFER_FILES   Default cap on files per transfer (default 5000)
    CALAGOPUS_LOG                  Log level written to stderr (default warn)

The API key needs, per server: control.start, control.stop, control.restart,
control.console, control.read-console, files.read, files.read-content and files.create.
Grant only what you want the agent to be able to do.

Unless CALAGOPUS_SKIP_STARTUP_CHECK is set, the panel URL and API key are verified at
startup and the process exits with code 2 when the panel cannot be used.";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--help" | "-h" | "help") => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Some("--version" | "-V" | "version") => {
            println!("calagopus-manage-mcp {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--list-tools") => {
            // A pure diagnostic: it reports what this build registers, so it must work
            // before any credentials exist. `CALAGOPUS_READ_ONLY` still applies, since it
            // decides which tools are registered.
            return list_tools();
        }
        _ => {}
    }

    init_logging();

    let config = match Config::from_env() {
        Ok(config) => config,
        Err(message) => {
            eprintln!("calagopus-manage-mcp: configuration error\n\n{message}\n");
            eprintln!(
                "Run `calagopus-manage-mcp --help` for the full list of environment variables."
            );
            return ExitCode::from(2);
        }
    };

    let sandbox = match LocalSandbox::new(&config.allow_dirs, config.allow_all_dir) {
        Ok(sandbox) => sandbox,
        Err(err) => {
            eprintln!("calagopus-manage-mcp: {err}");
            return ExitCode::from(2);
        }
    };

    let client = match PanelClient::new(&config) {
        Ok(client) => client,
        Err(err) => {
            eprintln!("calagopus-manage-mcp: could not build the HTTP client: {err}");
            return ExitCode::from(2);
        }
    };

    if args.first().map(String::as_str) == Some("--check") {
        return run_check(&client, &config, &sandbox).await;
    }

    // Verify the panel before opening the MCP session, so a wrong URL, an unreachable
    // panel or a refused key fails the process (exit 2) instead of surfacing on the
    // agent's first tool call. `CALAGOPUS_SKIP_STARTUP_CHECK=true` opts out.
    if config.verify_on_startup {
        match client.account().await {
            Ok(account) => {
                tracing::info!(user = %account.username, "panel reachable; API key accepted");
                if let Err(err) = client.list_servers(None, 1, 1).await {
                    tracing::warn!("the API key cannot list servers: {err}");
                }
            }
            Err(err) => {
                eprintln!("calagopus-manage-mcp: cannot use the Calagopus panel\n\n{err}\n");
                eprintln!(
                    "Fix CALAGOPUS_URL / CALAGOPUS_API_KEY, or set \
                     CALAGOPUS_SKIP_STARTUP_CHECK=true to start without verifying."
                );
                return ExitCode::from(2);
            }
        }
    }

    let server = CalagopusServer::new(client, config, sandbox);
    tracing::info!(
        tools = ?server.tool_names(),
        "starting calagopus-manage-mcp on stdio"
    );

    match server.serve(stdio()).await {
        Ok(service) => {
            if let Err(err) = service.waiting().await {
                eprintln!("calagopus-manage-mcp: session ended with an error: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("calagopus-manage-mcp: could not start the MCP session: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `--list-tools`: print the tool names this build registers.
fn list_tools() -> ExitCode {
    let config = Config::placeholder();
    let sandbox = match LocalSandbox::new(&config.allow_dirs, config.allow_all_dir) {
        Ok(sandbox) => sandbox,
        Err(err) => {
            eprintln!("calagopus-manage-mcp: {err}");
            return ExitCode::from(2);
        }
    };
    let client = match PanelClient::new(&config) {
        Ok(client) => client,
        Err(err) => {
            eprintln!("calagopus-manage-mcp: could not build the HTTP client: {err}");
            return ExitCode::from(2);
        }
    };

    let server = CalagopusServer::new(client, config, sandbox);
    for name in server.tool_names() {
        println!("{name}");
    }
    ExitCode::SUCCESS
}

/// `--check`: talk to the panel once so a misconfiguration is obvious before an agent
/// tries to use the tools.
async fn run_check(client: &PanelClient, config: &Config, sandbox: &LocalSandbox) -> ExitCode {
    println!("panel URL      {}", config.panel_url);
    println!("api key        {}", config.key_hint());
    if !config.key_looks_valid() {
        println!(
            "               note: a Calagopus key is 48 characters starting with `c7sp_`; \
             this one does not match, so double-check it was pasted in full"
        );
    }
    println!("allowed dirs   {}", sandbox.describe());
    println!("working dir    {}", sandbox.cwd().display());
    println!(
        "write tools    {}",
        if config.read_only {
            "disabled (CALAGOPUS_READ_ONLY)"
        } else {
            "enabled"
        }
    );
    if let Some(default) = &config.default_server {
        println!("default server {default}");
    }
    println!();

    match client.account().await {
        Ok(account) => {
            println!(
                "OK  authenticated as {} <{}>{}",
                account.username,
                account.email,
                if account.admin {
                    " [administrator]"
                } else {
                    ""
                }
            );
        }
        Err(err) => {
            eprintln!("FAILED  {err}");
            return ExitCode::FAILURE;
        }
    }

    match client.list_servers(None, 1, 5).await {
        Ok(page) => {
            println!("OK  {} server(s) visible to this key", page.total);
            for server in page.data.iter().take(5) {
                println!(
                    "      - {} ({})  node={}",
                    server.name, server.uuid_short, server.node_name
                );
            }
        }
        Err(err) => {
            eprintln!("WARN  the key cannot list servers: {err}");
        }
    }

    ExitCode::SUCCESS
}

fn init_logging() {
    // Diagnostics must never reach stdout — that stream carries the MCP protocol.
    let filter = std::env::var("CALAGOPUS_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .unwrap_or_else(|_| "warn".to_string());

    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(filter))
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false)
        .try_init();
}
