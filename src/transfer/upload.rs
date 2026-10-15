//! Enumerating local files and pushing them through the daemon's resumable upload.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

use crate::error::{PanelError, Result};
use crate::model::DirectoryEntry;
use crate::panel::{PanelClient, PatchOutcome};
use crate::remotepath;

use super::report::{FileOutcome, OutcomeStatus, TransferReport};

/// Number of consecutive offset conflicts tolerated before giving up on one file.
const MAX_CONFLICT_RETRIES: u32 = 4;
/// Number of expired-token refreshes tolerated before giving up on one file.
const MAX_TOKEN_REFRESHES: u32 = 4;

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
}
