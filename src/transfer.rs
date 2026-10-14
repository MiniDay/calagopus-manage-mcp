//! Download and upload engines.
//!
//! Both directions mirror the *structure* of what was asked for, the way `scp -r` does:
//! pulling `/plugins` into `D:\out` produces `D:\out\plugins\…`, and pushing
//! `D:\cfg\plugins` with `remote_path="/"` produces `/plugins/…`.
//!
//! Downloads prefer the single-request `files/contents` endpoint for small files and
//! fall back to the node's signed download URL (which streams and has no size cap) for
//! large ones, or when the panel answers `413` because the file exceeds its view limit.
//!
//! Uploads use the daemon's resumable protocol — `HEAD` for the current offset, then
//! `PATCH` chunks with `Upload-Offset` / `Upload-Length` / `Upload-Complete` — exactly
//! the sequence the panel's own file manager performs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rmcp::schemars;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

use crate::error::{PanelError, Result};
use crate::localfs::LocalSandbox;
use crate::model::{DirectoryEntry, human_bytes};
use crate::panel::{DIRECTORY_PAGE_SIZE, PanelClient, PatchOutcome};
use crate::remotepath;

/// Number of consecutive offset conflicts tolerated before giving up on one file.
const MAX_CONFLICT_RETRIES: u32 = 4;
/// Number of expired-token refreshes tolerated before giving up on one file.
const MAX_TOKEN_REFRESHES: u32 = 4;

/// How one file fared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeStatus {
    /// Transferred.
    Done,
    /// Left alone because it already existed and `overwrite` was false.
    Skipped,
    /// Failed; see `error`.
    Failed,
}

/// Per-file result.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct FileOutcome {
    /// Remote path for a download, or the remote destination for an upload.
    pub remote: String,
    /// Local path involved.
    pub local: String,
    /// What happened.
    pub status: OutcomeStatus,
    /// Bytes written or read.
    pub bytes: u64,
    /// Failure text, when `status` is `failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregate result of one transfer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TransferReport {
    /// One entry per file considered.
    pub outcomes: Vec<FileOutcome>,
    /// Files transferred successfully.
    pub files_done: u64,
    /// Files skipped because they already existed.
    pub files_skipped: u64,
    /// Files that failed.
    pub files_failed: u64,
    /// Total bytes transferred.
    pub bytes: u64,
    /// Anything the caller should know: limits hit, directories that could not be created.
    pub notes: Vec<String>,
}

impl TransferReport {
    fn record(&mut self, outcome: FileOutcome) {
        match outcome.status {
            OutcomeStatus::Done => {
                self.files_done += 1;
                self.bytes += outcome.bytes;
            }
            OutcomeStatus::Skipped => self.files_skipped += 1,
            OutcomeStatus::Failed => self.files_failed += 1,
        }
        self.outcomes.push(outcome);
    }

    /// One-line summary.
    #[must_use]
    pub fn summary(&self, verb: &str) -> String {
        let mut text = format!(
            "{verb} {} file(s), {} skipped, {} failed, {}",
            self.files_done,
            self.files_skipped,
            self.files_failed,
            human_bytes(self.bytes)
        );
        if self.files_failed > 0 {
            text.push_str(" — see failed entries for details");
        }
        text
    }

    /// Keep the outcome list from swamping a tool result.
    pub fn truncate_outcomes(&mut self, limit: usize) {
        if self.outcomes.len() > limit {
            let dropped = self.outcomes.len() - limit;
            self.outcomes.truncate(limit);
            self.notes.push(format!(
                "{dropped} further file result(s) omitted from this list"
            ));
        }
    }
}

/// One remote file selected for download.
#[derive(Debug, Clone)]
pub struct RemoteFile {
    /// Absolute remote path.
    pub remote: String,
    /// Path relative to the parent of the requested root, used for the local destination.
    pub relative: String,
    /// Size in bytes when the listing reported one.
    pub size: Option<u64>,
}

/// What a download call is about to do.
#[derive(Debug, Clone)]
pub struct DownloadPlan {
    /// Normalized remote path that was requested.
    pub root: String,
    /// True when the remote path is a directory.
    pub is_directory: bool,
    /// Files to fetch.
    pub files: Vec<RemoteFile>,
    /// Caveats discovered while planning.
    pub notes: Vec<String>,
}

/// Resolve `remote_path` (via `files/stat`) and expand directories into a file list.
pub async fn plan_download(
    client: &PanelClient,
    server: &str,
    remote_path: &str,
    max_files: u64,
) -> Result<DownloadPlan> {
    let root = remotepath::normalize(remote_path)?;
    let mut notes = Vec::new();

    if root == "/" {
        let files = walk_remote(client, server, "/", "", max_files, &mut notes).await?;
        return Ok(DownloadPlan {
            root,
            is_directory: true,
            files,
            notes,
        });
    }

    let parent = remotepath::parent(&root);
    let name = remotepath::basename(&root);
    let entries = client
        .stat(server, &parent, std::slice::from_ref(&name))
        .await?;
    let entry = entries
        .into_iter()
        .find(|entry| entry.name == name)
        .ok_or_else(|| PanelError::NotFound {
            detail: format!("`{root}` does not exist on this server"),
        })?;

    if !entry.directory {
        return Ok(DownloadPlan {
            is_directory: false,
            files: vec![RemoteFile {
                remote: root.clone(),
                relative: name,
                size: Some(entry.effective_size()),
            }],
            root,
            notes,
        });
    }

    let files = walk_remote(client, server, &root, &name, max_files, &mut notes).await?;
    Ok(DownloadPlan {
        root,
        is_directory: true,
        files,
        notes,
    })
}

/// Breadth-first walk of a remote directory, collecting regular files.
async fn walk_remote(
    client: &PanelClient,
    server: &str,
    root: &str,
    relative_prefix: &str,
    max_files: u64,
    notes: &mut Vec<String>,
) -> Result<Vec<RemoteFile>> {
    let mut files = Vec::new();
    let mut queue: std::collections::VecDeque<(String, String)> = std::collections::VecDeque::new();
    queue.push_back((root.to_string(), relative_prefix.to_string()));

    while let Some((directory, prefix)) = queue.pop_front() {
        let mut page = 1i64;
        loop {
            let listing = client
                .list_directory(server, &directory, page, DIRECTORY_PAGE_SIZE)
                .await?;
            let received = listing.entries.data.len();
            let total = listing.entries.total;

            for entry in listing.entries.data {
                if files.len() as u64 >= max_files {
                    notes.push(format!(
                        "stopped after {max_files} files; raise `max_files` or download a narrower path"
                    ));
                    return Ok(files);
                }

                let relative = if prefix.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{prefix}/{}", entry.name)
                };
                let remote = remotepath::join(&directory, &entry.name);

                if entry.directory {
                    queue.push_back((remote, relative));
                } else {
                    files.push(RemoteFile {
                        remote,
                        relative,
                        size: Some(entry.effective_size()),
                    });
                }
            }

            if received == 0 || page * DIRECTORY_PAGE_SIZE >= total {
                break;
            }
            page += 1;
        }
    }

    Ok(files)
}

/// Execute a download plan.
///
/// `destination_is_directory` carries the caller's intent for a *single-file* download:
/// when true the file is placed inside `destination` under its own name, otherwise
/// `destination` is the exact target path. The flag has to be decided before the path is
/// normalized, because normalizing drops the trailing separator that expresses it.
#[allow(clippy::too_many_arguments)]
pub async fn run_download(
    client: &PanelClient,
    server: &str,
    plan: &DownloadPlan,
    destination: &Path,
    destination_is_directory: bool,
    sandbox: &LocalSandbox,
    overwrite: bool,
    inline_limit: u64,
) -> Result<TransferReport> {
    let mut report = TransferReport::default();
    report.notes.extend(plan.notes.iter().cloned());

    for file in &plan.files {
        let target = if plan.is_directory || destination_is_directory {
            destination.join(relative_to_local(&file.relative))
        } else {
            destination.to_path_buf()
        };

        // Belt-and-braces: the sandbox check runs again on the concrete target so a
        // crafted `relative` coming back from the panel cannot escape either.
        let target = match sandbox.verify_path(&target) {
            Ok(path) => path,
            Err(err) => {
                report.record(FileOutcome {
                    remote: file.remote.clone(),
                    local: target.display().to_string(),
                    status: OutcomeStatus::Failed,
                    bytes: 0,
                    error: Some(err.to_string()),
                });
                continue;
            }
        };

        if !overwrite && target.exists() {
            report.record(FileOutcome {
                remote: file.remote.clone(),
                local: target.display().to_string(),
                status: OutcomeStatus::Skipped,
                bytes: 0,
                error: None,
            });
            continue;
        }

        match download_one(client, server, file, &target, inline_limit).await {
            Ok(bytes) => report.record(FileOutcome {
                remote: file.remote.clone(),
                local: target.display().to_string(),
                status: OutcomeStatus::Done,
                bytes,
                error: None,
            }),
            Err(err) => report.record(FileOutcome {
                remote: file.remote.clone(),
                local: target.display().to_string(),
                status: OutcomeStatus::Failed,
                bytes: 0,
                error: Some(err.to_string()),
            }),
        }
    }

    Ok(report)
}

async fn download_one(
    client: &PanelClient,
    server: &str,
    file: &RemoteFile,
    target: &Path,
    inline_limit: u64,
) -> Result<u64> {
    let use_inline = file.size.is_none_or(|size| size <= inline_limit);

    if use_inline {
        match client.contents(server, &file.remote).await {
            Ok(response) => return crate::panel::write_body_to_path(response, target).await,
            // The panel refuses files above `max_file_manager_view_size`; the signed
            // download URL has no such limit, so fall through to it.
            Err(PanelError::Http { status: 413, .. }) => {}
            Err(PanelError::Forbidden { .. })
            | Err(PanelError::Unauthorized { .. })
            | Err(PanelError::NotFound { .. }) => {
                return Err(PanelError::Invalid {
                    detail: format!("cannot read `{}` from this server", file.remote),
                });
            }
            Err(_) => {}
        }
    }

    let signed = client
        .download_url(
            server,
            &remotepath::parent(&file.remote),
            &remotepath::basename(&file.remote),
            false,
        )
        .await?;
    let response = client.fetch_url(&signed).await?;
    let bytes = crate::panel::write_body_to_path(response, target).await?;

    // The node's signed download URL is served by the daemon, not the panel; if it
    // disagrees with the listing we still report what actually landed on disk.
    if let Some(expected) = file.size
        && expected != bytes
    {
        tracing::debug!(
            remote = %file.remote,
            expected,
            actual = bytes,
            "downloaded size differs from the directory listing"
        );
    }
    Ok(bytes)
}

/// Remote paths always use `/`; turn one into platform path components.
fn relative_to_local(relative: &str) -> PathBuf {
    relative
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .fold(PathBuf::new(), |mut acc, segment| {
            // The panel should never hand back `..`, but never build a local path from
            // an unchecked component.
            if segment != ".." {
                acc.push(segment);
            }
            acc
        })
}

// --------------------------------------------------------------------- upload

/// One local file selected for upload.
#[derive(Debug, Clone)]
pub struct LocalFile {
    /// Absolute local path.
    pub path: PathBuf,
    /// Path relative to the parent of the requested root.
    pub relative: String,
    /// Size in bytes.
    pub size: u64,
}

/// What an upload call is about to do.
#[derive(Debug, Clone)]
pub struct UploadPlan {
    /// Local root that was requested.
    pub root: PathBuf,
    /// True when the local path is a directory.
    pub is_directory: bool,
    /// Files to send.
    pub files: Vec<LocalFile>,
    /// Caveats discovered while planning.
    pub notes: Vec<String>,
}

/// Enumerate a local file or directory.
pub fn plan_upload(local_path: &Path, max_files: u64) -> Result<UploadPlan> {
    let metadata = std::fs::symlink_metadata(local_path).map_err(|e| PanelError::Local {
        detail: format!("local path {} is not readable: {e}", local_path.display()),
    })?;

    let mut notes = Vec::new();

    if metadata.is_file() {
        let name = local_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .ok_or_else(|| PanelError::Invalid {
                detail: format!("{} has no file name", local_path.display()),
            })?;
        return Ok(UploadPlan {
            root: local_path.to_path_buf(),
            is_directory: false,
            files: vec![LocalFile {
                path: local_path.to_path_buf(),
                relative: name,
                size: metadata.len(),
            }],
            notes,
        });
    }

    if !metadata.is_dir() {
        return Err(PanelError::Invalid {
            detail: format!(
                "{} is neither a regular file nor a directory (symlinks are not followed)",
                local_path.display()
            ),
        });
    }

    let base_name = local_path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();

    let mut files = Vec::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(local_path.to_path_buf(), base_name)];

    while let Some((directory, prefix)) = stack.pop() {
        let entries = std::fs::read_dir(&directory).map_err(|e| PanelError::Local {
            detail: format!("could not read directory {}: {e}", directory.display()),
        })?;

        for entry in entries {
            let entry = entry.map_err(|e| PanelError::Local {
                detail: format!("could not read an entry of {}: {e}", directory.display()),
            })?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };

            let file_type = entry.file_type().map_err(|e| PanelError::Local {
                detail: format!("could not stat {}: {e}", path.display()),
            })?;

            if file_type.is_symlink() {
                notes.push(format!(
                    "skipped symlink {} (links are not followed)",
                    path.display()
                ));
                continue;
            }

            if file_type.is_dir() {
                stack.push((path, relative));
                continue;
            }

            if !file_type.is_file() {
                notes.push(format!("skipped special file {}", path.display()));
                continue;
            }

            if files.len() as u64 >= max_files {
                notes.push(format!(
                    "stopped after {max_files} files; raise `max_files` or upload a narrower path"
                ));
                return Ok(UploadPlan {
                    root: local_path.to_path_buf(),
                    is_directory: true,
                    files,
                    notes,
                });
            }

            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            files.push(LocalFile {
                path,
                relative,
                size,
            });
        }
    }

    files.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(UploadPlan {
        root: local_path.to_path_buf(),
        is_directory: true,
        files,
        notes,
    })
}

/// Execute an upload plan.
pub async fn run_upload(
    client: &PanelClient,
    server: &str,
    plan: &UploadPlan,
    remote_base: &str,
    overwrite: bool,
    chunk_size: u64,
) -> Result<TransferReport> {
    let remote_base = remotepath::normalize(remote_base)?;
    let mut report = TransferReport::default();
    report.notes.extend(plan.notes.iter().cloned());

    let mut known_directories: HashSet<String> = HashSet::new();
    // Only the server root is assumed to exist. The destination itself is created on
    // demand, the same way `mkdir -p` precedes an `scp` into a fresh directory.
    known_directories.insert("/".to_string());

    for file in &plan.files {
        let relative = match remote_base.as_str() {
            "/" => file.relative.clone(),
            base => format!("{}/{}", base.trim_end_matches('/'), file.relative),
        };
        let remote = match remotepath::normalize(&format!("/{relative}")) {
            Ok(path) => path,
            Err(err) => {
                report.record(FileOutcome {
                    remote: relative,
                    local: file.path.display().to_string(),
                    status: OutcomeStatus::Failed,
                    bytes: 0,
                    error: Some(err.to_string()),
                });
                continue;
            }
        };

        if !overwrite && remote_exists(client, server, &remote).await? {
            report.record(FileOutcome {
                remote,
                local: file.path.display().to_string(),
                status: OutcomeStatus::Skipped,
                bytes: 0,
                error: None,
            });
            continue;
        }

        if let Err(err) = ensure_remote_directory(
            client,
            server,
            &remotepath::parent(&remote),
            &mut known_directories,
        )
        .await
        {
            report.record(FileOutcome {
                remote,
                local: file.path.display().to_string(),
                status: OutcomeStatus::Failed,
                bytes: 0,
                error: Some(err.to_string()),
            });
            continue;
        }

        match upload_one(client, server, &remote, &file.path, file.size, chunk_size).await {
            Ok(bytes) => report.record(FileOutcome {
                remote,
                local: file.path.display().to_string(),
                status: OutcomeStatus::Done,
                bytes,
                error: None,
            }),
            Err(err) => report.record(FileOutcome {
                remote,
                local: file.path.display().to_string(),
                status: OutcomeStatus::Failed,
                bytes: 0,
                error: Some(err.to_string()),
            }),
        }
    }

    Ok(report)
}

/// Check whether a remote path already exists.
async fn remote_exists(client: &PanelClient, server: &str, remote: &str) -> Result<bool> {
    let parent = remotepath::parent(remote);
    let name = remotepath::basename(remote);
    if name.is_empty() {
        return Ok(true);
    }
    let entries = client
        .stat(server, &parent, std::slice::from_ref(&name))
        .await?;
    Ok(entries.iter().any(|entry| entry.name == name))
}

/// Create every missing ancestor of `directory`.
async fn ensure_remote_directory(
    client: &PanelClient,
    server: &str,
    directory: &str,
    known: &mut HashSet<String>,
) -> Result<()> {
    if known.contains(directory) {
        return Ok(());
    }

    for ancestor in remotepath::ancestors(directory) {
        if known.contains(&ancestor) {
            continue;
        }
        let parent = remotepath::parent(&ancestor);
        let name = remotepath::basename(&ancestor);

        match client
            .stat(server, &parent, std::slice::from_ref(&name))
            .await
        {
            Ok(entries)
                if entries
                    .iter()
                    .any(|entry: &DirectoryEntry| entry.name == name) => {}
            Ok(_) => {
                match client.create_directory(server, &parent, &name).await {
                    Ok(()) => {}
                    // Racy double-create, or a panel that reports success differently.
                    Err(PanelError::Http {
                        status: 409 | 412, ..
                    })
                    | Err(PanelError::Conflict { .. }) => {}
                    Err(err) => return Err(err),
                }
            }
            Err(PanelError::NotFound { .. }) => {
                return Err(PanelError::Invalid {
                    detail: format!(
                        "the destination directory `{parent}` does not exist on this server"
                    ),
                });
            }
            Err(err) => return Err(err),
        }

        known.insert(ancestor);
    }

    Ok(())
}

/// Upload one file through the daemon's resumable endpoint.
async fn upload_one(
    client: &PanelClient,
    server: &str,
    remote: &str,
    local: &Path,
    size: u64,
    chunk_size: u64,
) -> Result<u64> {
    let directory = remotepath::parent(remote);
    let name = remotepath::basename(remote);

    let mut url = client.upload_url(server, &directory, &name).await?;
    let mut offset = client.upload_offset(&url).await.unwrap_or(0);
    if offset > size {
        // A partial file left over from a different upload; restart from scratch.
        offset = 0;
    }

    let mut file = tokio::fs::File::open(local)
        .await
        .map_err(|e| PanelError::Local {
            detail: format!("could not open {}: {e}", local.display()),
        })?;
    if offset > 0 {
        file.seek(SeekFrom::Start(offset))
            .await
            .map_err(|e| PanelError::Local {
                detail: format!("could not seek in {}: {e}", local.display()),
            })?;
    }

    // An empty file still needs one finalising request for the daemon to create it.
    if size == 0 {
        for _ in 0..MAX_TOKEN_REFRESHES {
            match client.upload_chunk(&url, Vec::new(), 0, 0, true).await? {
                PatchOutcome::Accepted => return Ok(0),
                PatchOutcome::TokenExpired => {
                    url = client.upload_url(server, &directory, &name).await?;
                }
                PatchOutcome::Conflict { .. } => return Ok(0),
            }
        }
        return Err(PanelError::Invalid {
            detail: "the node kept refusing the upload token for an empty file".to_string(),
        });
    }

    let mut conflicts = 0u32;
    let mut refreshes = 0u32;

    while offset < size {
        let take = (size - offset).min(chunk_size) as usize;
        let mut buffer = vec![0u8; take];
        file.read_exact(&mut buffer)
            .await
            .map_err(|e| PanelError::Local {
                detail: format!("could not read {}: {e}", local.display()),
            })?;

        let is_last = offset + take as u64 >= size;
        match client
            .upload_chunk(&url, buffer, offset, size, is_last)
            .await?
        {
            PatchOutcome::Accepted => {
                offset += take as u64;
            }
            PatchOutcome::TokenExpired => {
                refreshes += 1;
                if refreshes > MAX_TOKEN_REFRESHES {
                    return Err(PanelError::Invalid {
                        detail: format!(
                            "the node kept expiring the upload token for {remote}; try again"
                        ),
                    });
                }
                url = client.upload_url(server, &directory, &name).await?;
            }
            PatchOutcome::Conflict { offset: real } => {
                conflicts += 1;
                if conflicts > MAX_CONFLICT_RETRIES {
                    return Err(PanelError::Invalid {
                        detail: format!(
                            "the node and this client disagree about the upload offset for {remote} \
                             ({conflicts} conflicts); delete the partial file on the server and retry"
                        ),
                    });
                }
                let next = real.unwrap_or(0).min(size);
                offset = next;
                file.seek(SeekFrom::Start(offset))
                    .await
                    .map_err(|e| PanelError::Local {
                        detail: format!("could not seek in {}: {e}", local.display()),
                    })?;
            }
        }
    }

    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_remote_paths_to_platform_paths() {
        assert_eq!(
            relative_to_local("plugins/config.yml"),
            Path::new("plugins/config.yml")
        );
        assert_eq!(relative_to_local("a/../b"), Path::new("a/b"));
        assert_eq!(relative_to_local("./a"), Path::new("a"));
    }

    #[test]
    fn plans_an_upload_for_a_directory() {
        let root = crate::testutil::scratch_dir("upload");
        let nested = root.join("plugins");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(root.join("server.properties"), b"level-name=world").unwrap();
        std::fs::write(nested.join("config.yml"), b"enabled: true").unwrap();

        let plan = plan_upload(&root, 100).unwrap();
        assert!(plan.is_directory);
        let relatives: Vec<&str> = plan.files.iter().map(|f| f.relative.as_str()).collect();
        let dir_name = root.file_name().unwrap().to_string_lossy().to_string();
        assert!(relatives.contains(&format!("{dir_name}/plugins/config.yml").as_str()));
        assert!(relatives.contains(&format!("{dir_name}/server.properties").as_str()));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn plans_an_upload_for_a_single_file() {
        let path = crate::testutil::scratch_dir("single").join("hello.txt");
        std::fs::write(&path, b"hello").unwrap();
        let plan = plan_upload(&path, 10).unwrap();
        assert!(!plan.is_directory);
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.files[0].size, 5);
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn builds_a_report_summary() {
        let mut report = TransferReport::default();
        report.record(FileOutcome {
            remote: "/a".into(),
            local: "a".into(),
            status: OutcomeStatus::Done,
            bytes: 1024,
            error: None,
        });
        report.record(FileOutcome {
            remote: "/b".into(),
            local: "b".into(),
            status: OutcomeStatus::Skipped,
            bytes: 0,
            error: None,
        });
        assert_eq!(
            report.summary("Downloaded"),
            "Downloaded 1 file(s), 1 skipped, 0 failed, 1.0 KiB"
        );
    }
}
