//! `calagopus_server_files_tree`, `calagopus_server_download` and
//! `calagopus_server_upload`.

use rmcp::ErrorData as McpError;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};

use crate::model::human_bytes;
use crate::remotepath;
use crate::transfer;
use crate::tree::{self, TreeOptions};

use super::args::{DownloadArgs, FilesTreeArgs, UploadArgs};
use super::render::{has_file_extension, ok_json, tool_error, transfer_out};
use super::results::{TransferOut, TreeOut};
use super::{CalagopusServer, TRANSFER_OUTCOME_LIMIT};

#[tool_router(router = files_router, vis = "pub(crate)")]
impl CalagopusServer {
    /// Show a remote directory as a tree.
    #[tool(
        name = "calagopus_server_files_tree",
        description = "List a server's files as a browsable tree, with sizes, up to a configurable depth and \
                       entry budget. Use it to see what exists before calling calagopus_server_download or \
                       calagopus_server_upload. Requires `files.read`."
    )]
    pub async fn server_files_tree(
        &self,
        Parameters(args): Parameters<FilesTreeArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let path = args.path.as_deref().unwrap_or("/");
        let options = TreeOptions {
            max_depth: args.depth.unwrap_or(3).clamp(1, tree::MAX_DEPTH),
            max_entries: args
                .max_entries
                .unwrap_or(2_000)
                .clamp(1, tree::MAX_ENTRIES),
            include_files: args.include_files.unwrap_or(true),
        };

        let built = match tree::build(&self.client, &server.uuid, path, &options).await {
            Ok(built) => built,
            Err(err) => return tool_error(err),
        };

        let rendered = built.render();
        let out = TreeOut {
            root: built.root.clone(),
            summary: built.summary(),
            entry_count: built.nodes.len().saturating_sub(1),
            truncated: built.truncated,
            notes: built.notes.clone(),
            tree: rendered.clone(),
        };

        // The rendered tree already carries the root path and the summary line, so the
        // text only needs to say which server it came from.
        let mut text = format!("{}\n{rendered}", server.name);
        if !built.notes.is_empty() {
            text.push('\n');
            for note in &built.notes {
                text.push_str(&format!("note: {note}\n"));
            }
        }

        ok_json(out, text)
    }

    /// Download a remote file or directory into a local directory.
    #[tool(
        name = "calagopus_server_download",
        description = "Download a file or a whole directory from a server onto this machine. Directory \
                       structure is preserved. Prefer passing an absolute `local_path`; relative paths \
                       (including an omitted `local_path`, which defaults to `.`) resolve against the \
                       process working directory (`cwd`), and resolved paths must stay within the \
                       allowed local directories. Use `dry_run: true` first to see exactly what would \
                       be written. Requires `files.read-content`."
    )]
    pub async fn server_download(
        &self,
        Parameters(args): Parameters<DownloadArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let max_files = args
            .max_files
            .unwrap_or(self.config.max_transfer_files)
            .max(1);
        let plan =
            match transfer::plan_download(&self.client, &server.uuid, &args.remote_path, max_files)
                .await
            {
                Ok(plan) => plan,
                Err(err) => return tool_error(err),
            };

        let dry_run = args.dry_run.unwrap_or(false);
        let destination_hint = args.local_path.clone().unwrap_or_else(|| ".".to_string());

        let mut text = format!(
            "{}: {} ({} file(s)) → local `{}`{}\n",
            server.name,
            plan.root,
            plan.files.len(),
            destination_hint,
            if dry_run { "  [dry run]" } else { "" }
        );
        for note in &plan.notes {
            text.push_str(&format!("note: {note}\n"));
        }

        if dry_run {
            for file in plan.files.iter().take(TRANSFER_OUTCOME_LIMIT) {
                text.push_str(&format!(
                    "  {}  {}\n",
                    human_bytes(file.size.unwrap_or(0)),
                    file.relative
                ));
            }
            if plan.files.len() > TRANSFER_OUTCOME_LIMIT {
                text.push_str(&format!(
                    "  …and {} more\n",
                    plan.files.len() - TRANSFER_OUTCOME_LIMIT
                ));
            }
            return ok_json(
                TransferOut {
                    dry_run: true,
                    summary: format!("Would download {} file(s)", plan.files.len()),
                    files_done: 0,
                    files_skipped: 0,
                    files_failed: 0,
                    bytes: plan.files.iter().map(|f| f.size.unwrap_or(0)).sum(),
                    outcomes: Vec::new(),
                    notes: plan.notes.clone(),
                },
                text,
            );
        }

        let destination = match self.sandbox.resolve_output(&destination_hint) {
            Ok(path) => path,
            Err(err) => return tool_error(err),
        };
        // Decide "is this a folder?" before normalizing, since normalization drops the
        // trailing separator that expresses exactly that. A path that does not exist and
        // carries no extension is how "download into this folder" is normally written, and
        // treating it as a file name would quietly create a file named after the folder.
        let destination_is_directory = plan.is_directory
            || destination_hint.ends_with(['/', '\\'])
            || destination.is_dir()
            || (!destination.exists() && !has_file_extension(&destination));

        let mut report = match transfer::run_download(
            &self.client,
            &server.uuid,
            &plan,
            &destination,
            destination_is_directory,
            &self.sandbox,
            args.overwrite.unwrap_or(false),
            self.config.inline_download_limit,
        )
        .await
        {
            Ok(report) => report,
            Err(err) => return tool_error(err),
        };

        report.truncate_outcomes(TRANSFER_OUTCOME_LIMIT);
        text.push_str(&format!("\n{}\n", report.summary("Downloaded")));
        for outcome in &report.outcomes {
            let marker = match outcome.status {
                transfer::OutcomeStatus::Done => "ok  ",
                transfer::OutcomeStatus::Skipped => "skip",
                transfer::OutcomeStatus::Failed => "FAIL",
            };
            text.push_str(&format!(
                "  [{marker}] {} → {}{}\n",
                outcome.remote,
                outcome.local,
                outcome
                    .error
                    .as_ref()
                    .map(|e| format!("  ({e})"))
                    .unwrap_or_default()
            ));
        }
        for note in &report.notes {
            text.push_str(&format!("note: {note}\n"));
        }

        ok_json(transfer_out(report, false), text)
    }

    /// Upload a local file or directory to a server.
    #[tool(
        name = "calagopus_server_upload",
        description = "Upload a local file or directory to a server, creating any missing remote directories. \
                       A directory keeps its own name inside the destination, mirroring the local layout. \
                       Prefer passing an absolute `local_path`; relative paths resolve against the \
                       process working directory (`cwd`), and resolved paths must stay within the \
                       allowed local directories. Use `dry_run: true` first to see exactly what would \
                       be sent. Requires `files.create`."
    )]
    pub async fn server_upload(
        &self,
        Parameters(args): Parameters<UploadArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let source = match self.sandbox.resolve_input(&args.local_path) {
            Ok(path) => path,
            Err(err) => return tool_error(err),
        };

        let max_files = args
            .max_files
            .unwrap_or(self.config.max_transfer_files)
            .max(1);
        let plan = match transfer::plan_upload(&source, max_files) {
            Ok(plan) => plan,
            Err(err) => return tool_error(err),
        };

        let remote_base = match remotepath::normalize(args.remote_path.as_deref().unwrap_or("/")) {
            Ok(path) => path,
            Err(err) => return tool_error(err),
        };

        let dry_run = args.dry_run.unwrap_or(false);
        let mut text = format!(
            "{}: local {} `{}` ({} file(s)) → remote `{}`{}\n",
            server.name,
            if plan.is_directory {
                "directory"
            } else {
                "file"
            },
            plan.root.display(),
            plan.files.len(),
            remote_base,
            if dry_run { "  [dry run]" } else { "" }
        );
        for note in &plan.notes {
            text.push_str(&format!("note: {note}\n"));
        }

        if dry_run {
            for file in plan.files.iter().take(TRANSFER_OUTCOME_LIMIT) {
                text.push_str(&format!(
                    "  {}  {} → {}\n",
                    human_bytes(file.size),
                    file.relative,
                    remotepath::join(&remote_base, &file.relative)
                ));
            }
            if plan.files.len() > TRANSFER_OUTCOME_LIMIT {
                text.push_str(&format!(
                    "  …and {} more\n",
                    plan.files.len() - TRANSFER_OUTCOME_LIMIT
                ));
            }
            return ok_json(
                TransferOut {
                    dry_run: true,
                    summary: format!("Would upload {} file(s)", plan.files.len()),
                    files_done: 0,
                    files_skipped: 0,
                    files_failed: 0,
                    bytes: plan.files.iter().map(|f| f.size).sum(),
                    outcomes: Vec::new(),
                    notes: plan.notes.clone(),
                },
                text,
            );
        }

        let mut report = match transfer::run_upload(
            &self.client,
            &server.uuid,
            &plan,
            &remote_base,
            args.overwrite.unwrap_or(false),
            self.config.upload_chunk_size,
        )
        .await
        {
            Ok(report) => report,
            Err(err) => return tool_error(err),
        };

        report.truncate_outcomes(TRANSFER_OUTCOME_LIMIT);
        text.push_str(&format!("\n{}\n", report.summary("Uploaded")));
        for outcome in &report.outcomes {
            let marker = match outcome.status {
                transfer::OutcomeStatus::Done => "ok  ",
                transfer::OutcomeStatus::Skipped => "skip",
                transfer::OutcomeStatus::Failed => "FAIL",
            };
            text.push_str(&format!(
                "  [{marker}] {} ← {}{}\n",
                outcome.remote,
                outcome.local,
                outcome
                    .error
                    .as_ref()
                    .map(|e| format!("  ({e})"))
                    .unwrap_or_default()
            ));
        }
        for note in &report.notes {
            text.push_str(&format!("note: {note}\n"));
        }

        ok_json(transfer_out(report, false), text)
    }
}
