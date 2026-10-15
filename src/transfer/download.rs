//! Resolving and executing downloads from the panel onto local disk.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use crate::error::{PanelError, Result};
use crate::localfs::LocalSandbox;
use crate::panel::{DIRECTORY_PAGE_SIZE, PanelClient};
use crate::remotepath;

use super::report::{FileOutcome, OutcomeStatus, TransferReport};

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
    let mut queue: VecDeque<(String, String)> = VecDeque::new();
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
}
